//! The animated particle field (GPU-003).
//!
//! Particle state lives in a private Metal buffer per window: `particles_seed`
//! initializes it from the seed, `particles_step` integrates it on a fixed
//! time step, and `particle_vertex`/`particle_fragment` draw it as instanced
//! soft discs into the pass texture. The CPU sends only the time, step count
//! and theme colors. Positions are kept in the unit square, so a resize or a
//! backing-scale change keeps the simulation and only replaces the texture.
//!
//! Animation is suspended, and no frame is requested, while the field is
//! suspended explicitly, its window is inactive, or the user asked to reduce
//! motion; a field that is not painted is not encoded at all.

use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_apple::{MetalFrame, MetalPass, MetalSurface};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBuffer, MTLCommandBuffer, MTLCommandEncoder, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPipelineState,
    MTLSize, MTLTexture,
};

use super::governor::{self, BUDGET, Rejection};
use super::metal::{
    self, Ensured, PassCounters, PassStats, Shared, TargetBinding, Targets, device_kit, lock,
};
use super::sdf::Rgba;

/// The fixed simulation step, in seconds.
pub const STEP_SECONDS: f64 = 1.0 / 120.0;
const PARTICLE_BYTES: usize = 32;

/// What a field simulates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleConfig {
    pub count: u32,
    pub seed: u32,
    /// Flow speed in unit squares per second.
    pub speed: f32,
    /// Disc radius in points (scaled per particle by 0.6..2.0).
    pub radius: f32,
}

impl Default for ParticleConfig {
    fn default() -> Self {
        Self {
            count: 4096,
            seed: 7,
            speed: 0.12,
            radius: 2.5,
        }
    }
}

/// Where a paint takes its simulation time from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParticleClock {
    /// Wall-clock time while the field is active.
    Live,
    /// A fixture time in seconds: deterministic for a given seed.
    Fixed(f64),
}

/// A particle field shared by every window that paints it.
#[derive(Clone)]
pub struct ParticleField(Arc<FieldState>);

struct FieldState {
    config: ParticleConfig,
    counters: PassCounters,
    suspended: AtomicBool,
    clock: Mutex<LiveClock>,
    gpu: Mutex<FieldGpu>,
}

struct LiveClock {
    origin: Instant,
    paused_at: Option<Instant>,
    paused_total: Duration,
}

impl LiveClock {
    fn now(&self) -> f64 {
        let end = self.paused_at.unwrap_or_else(Instant::now);
        (end.duration_since(self.origin) - self.paused_total).as_secs_f64()
    }

    fn set_running(&mut self, running: bool) {
        match (running, self.paused_at) {
            (true, Some(paused_at)) => {
                self.paused_total += paused_at.elapsed();
                self.paused_at = None;
            }
            (false, None) => self.paused_at = Some(Instant::now()),
            _ => {}
        }
    }
}

#[derive(Default)]
struct FieldGpu {
    kits: HashMap<usize, FieldPipelines>,
    targets: Targets<Simulation>,
}

#[derive(Clone)]
struct FieldPipelines {
    seed: Shared<dyn MTLComputePipelineState>,
    step: Shared<dyn MTLComputePipelineState>,
    draw: Shared<dyn MTLRenderPipelineState>,
}

/// A window's simulation: its state buffer and what its texture shows.
struct Simulation {
    state: Option<Shared<dyn MTLBuffer>>,
    /// Simulated time reached, in whole steps.
    steps_done: u64,
    drawn: Option<DrawKey>,
}

#[derive(Clone, Copy, PartialEq)]
struct DrawKey {
    steps_done: u64,
    scale: u32,
    palette: [[u32; 4]; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ParticleParams {
    count: u32,
    steps: u32,
    seed: u32,
    _pad0: u32,
    dt: f32,
    time0: f32,
    speed: f32,
    _pad1: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ParticleDraw {
    viewport: [f32; 2],
    scale: f32,
    radius: f32,
    colors: [Rgba; 3],
}

impl ParticleField {
    /// A field of `config.count` particles; refused before any allocation if
    /// the count exceeds the budget.
    pub fn new(config: ParticleConfig) -> Result<Self, Rejection> {
        governor::check_particles(config.count)?;
        Ok(Self(Arc::new(FieldState {
            config,
            counters: PassCounters::default(),
            suspended: AtomicBool::new(false),
            clock: Mutex::new(LiveClock {
                origin: Instant::now(),
                paused_at: None,
                paused_total: Duration::ZERO,
            }),
            gpu: Mutex::new(FieldGpu::default()),
        })))
    }

    pub fn config(&self) -> ParticleConfig {
        self.0.config
    }

    /// Suspends or resumes animation explicitly (for example while the Lab
    /// shows another page).
    pub fn set_suspended(&self, suspended: bool) {
        self.0.suspended.store(suspended, Ordering::Relaxed);
    }

    pub fn is_suspended(&self) -> bool {
        self.0.suspended.load(Ordering::Relaxed)
    }

    /// Runs the live clock while `active`, pauses it otherwise. Returns
    /// whether the field should keep requesting frames.
    pub fn update_activity(&self, window_active: bool, reduce_motion: bool) -> bool {
        let running = window_active && !reduce_motion && !self.is_suspended();
        lock(&self.0.clock).set_running(running);
        running
    }

    /// Seconds of live time the field has run.
    pub fn live_time(&self) -> f64 {
        lock(&self.0.clock).now()
    }

    pub fn stats(&self) -> PassStats {
        self.0.counters.snapshot()
    }

    pub fn bindings(&self) -> Vec<TargetBinding> {
        lock(&self.0.gpu).targets.bindings()
    }

    /// The surface to paint at `scale` with `palette` (straight colors from
    /// the theme).
    pub fn surface(&self, clock: ParticleClock, scale: f32, palette: [Rgba; 3]) -> MetalSurface {
        let time = match clock {
            ParticleClock::Live => self.live_time(),
            ParticleClock::Fixed(time) => time,
        };
        MetalSurface(Arc::new(ParticleSurface {
            field: self.0.clone(),
            time: time.max(0.0),
            fixture: matches!(clock, ParticleClock::Fixed(_)),
            scale,
            palette,
        }))
    }
}

/// One paint of a [`ParticleField`]; registered with the renderer.
pub(crate) struct ParticleSurface {
    field: Arc<FieldState>,
    time: f64,
    fixture: bool,
    scale: f32,
    palette: [Rgba; 3],
}

impl ParticleSurface {
    fn pipelines(&self, gpu: &mut FieldGpu, frame: &MetalFrame<'_>) -> Option<FieldPipelines> {
        let counters = &self.field.counters;
        let device = metal::address(frame.device);
        if let Some(pipelines) = gpu.kits.get(&device) {
            return Some(pipelines.clone());
        }
        let built = device_kit(frame.device).and_then(|kit| {
            Ok(FieldPipelines {
                seed: kit.compute_pipeline("particles_seed")?,
                step: kit.compute_pipeline("particles_step")?,
                draw: kit.render_pipeline("particles", "particle_vertex", "particle_fragment")?,
            })
        });
        match built {
            Ok(pipelines) => {
                PassCounters::bump(&counters.pipeline_builds);
                gpu.kits.insert(device, pipelines.clone());
                Some(pipelines)
            }
            Err(error) => {
                tracing::warn!("particle pipelines: {error:#}");
                PassCounters::bump(&counters.failures);
                None
            }
        }
    }
}

fn dispatch(
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    pipeline: &ProtocolObject<dyn MTLComputePipelineState>,
    state: &ProtocolObject<dyn MTLBuffer>,
    params: &ParticleParams,
) -> Option<()> {
    let encoder = command_buffer.computeCommandEncoder()?;
    encoder.setComputePipelineState(pipeline);
    // SAFETY: `params` is plain `repr(C)` data copied by Metal; the state
    // buffer holds `count` particles.
    unsafe {
        encoder.setBuffer_offset_atIndex(Some(state), 0, 0);
        encoder.setBytes_length_atIndex(
            NonNull::from(params).cast(),
            std::mem::size_of::<ParticleParams>(),
            1,
        );
    }
    let width = pipeline.maxTotalThreadsPerThreadgroup().clamp(1, 256);
    encoder.dispatchThreads_threadsPerThreadgroup(
        MTLSize {
            width: params.count as usize,
            height: 1,
            depth: 1,
        },
        MTLSize {
            width,
            height: 1,
            depth: 1,
        },
    );
    encoder.endEncoding();
    Some(())
}

impl MetalPass for ParticleSurface {
    fn label(&self) -> &'static str {
        "particle field"
    }

    fn encode(&self, frame: &MetalFrame<'_>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        let field = &*self.field;
        let config = field.config;
        let counters = &field.counters;
        PassCounters::bump(&counters.encode_calls);
        let width = frame.size.width.0.max(0) as u32;
        let height = frame.size.height.0.max(0) as u32;

        let mut gpu = lock(&field.gpu);
        gpu.targets.prune(counters);
        let pipelines = self.pipelines(&mut gpu, frame)?;
        let ensured = gpu
            .targets
            .ensure(
                frame.renderer_id,
                frame.device,
                width,
                height,
                "particle field",
                counters,
                || Simulation {
                    state: None,
                    steps_done: 0,
                    drawn: None,
                },
            )
            .ok()?;
        let (target, simulation) = gpu.targets.get_mut(frame.renderer_id)?;
        if ensured == Ensured::Created {
            simulation.drawn = None;
        }

        let target_steps = (self.time / STEP_SECONDS).floor() as u64;
        let mut reseed = simulation.state.is_none();
        if self.fixture && target_steps < simulation.steps_done {
            // A fixture asked for an earlier time: replay from the seed.
            reseed = true;
        }
        let from = if reseed { 0 } else { simulation.steps_done };
        let mut steps = target_steps.saturating_sub(from);
        if let Err(rejection) = governor::check_steps(steps.min(u32::MAX as u64) as u32) {
            // Bounded work per frame: a long pause skips ahead instead of
            // replaying every missed step.
            tracing::debug!("particle field: {rejection}");
            PassCounters::bump(&counters.rejections);
            steps = BUDGET.max_steps_per_frame as u64;
        }

        let key = DrawKey {
            steps_done: target_steps.max(from + steps),
            scale: self.scale.to_bits(),
            palette: self.palette.map(|color| color.map(f32::to_bits)),
        };
        if !reseed && steps == 0 && simulation.drawn == Some(key) {
            PassCounters::bump(&counters.reused);
            return Some(target.texture.retained());
        }

        let command_buffer = frame.command_buffer()?;
        if reseed {
            if simulation.state.is_none() {
                let buffer =
                    metal::private_buffer(frame.device, config.count as usize * PARTICLE_BYTES)
                        .inspect_err(|_| PassCounters::bump(&counters.failures))
                        .ok()?;
                PassCounters::bump(&counters.buffer_uploads);
                simulation.state = Some(buffer);
            }
            let state = simulation.state.as_ref()?;
            dispatch(
                command_buffer,
                &pipelines.seed,
                state,
                &ParticleParams {
                    count: config.count,
                    steps: 0,
                    seed: config.seed,
                    _pad0: 0,
                    dt: STEP_SECONDS as f32,
                    time0: 0.0,
                    speed: config.speed,
                    _pad1: 0.0,
                },
            )?;
            simulation.steps_done = 0;
        }
        let state = simulation.state.clone()?;
        if steps > 0 {
            // Skipping ahead resumes the flow at the target time.
            let first = target_steps
                .saturating_sub(steps)
                .max(simulation.steps_done);
            dispatch(
                command_buffer,
                &pipelines.step,
                &state,
                &ParticleParams {
                    count: config.count,
                    steps: steps as u32,
                    seed: config.seed,
                    _pad0: 0,
                    dt: STEP_SECONDS as f32,
                    time0: (first as f64 * STEP_SECONDS) as f32,
                    speed: config.speed,
                    _pad1: 0.0,
                },
            )?;
            simulation.steps_done = first + steps;
        }

        let encoder = metal::clear_pass(command_buffer, &target.texture)?;
        encoder.setRenderPipelineState(&pipelines.draw);
        let draw = ParticleDraw {
            viewport: [width as f32, height as f32],
            scale: self.scale,
            radius: config.radius,
            colors: self.palette,
        };
        // SAFETY: plain `repr(C)` data copied by Metal; the state buffer
        // holds `count` particles, one instance each.
        unsafe {
            encoder.setVertexBuffer_offset_atIndex(Some(&state), 0, 0);
            encoder.setVertexBytes_length_atIndex(
                NonNull::from(&draw).cast(),
                std::mem::size_of::<ParticleDraw>(),
                1,
            );
            encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                MTLPrimitiveType::TriangleStrip,
                0,
                4,
                config.count as usize,
            );
        }
        encoder.endEncoding();
        simulation.drawn = Some(DrawKey {
            steps_done: simulation.steps_done,
            ..key
        });
        PassCounters::bump(&counters.encodes);
        Some(target.texture.retained())
    }
}
