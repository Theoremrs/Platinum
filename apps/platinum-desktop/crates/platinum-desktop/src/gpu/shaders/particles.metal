// Particle field (GPU-003), Platinum original. Particle state lives in a
// private GPU buffer: seeded and integrated by compute kernels on a fixed
// time step, drawn as instanced soft discs into the pass texture.

struct Particle {
  float2 pos;   // unit square, wraps
  float2 vel;   // unit square per second
  float phase;
  float hue;
  float size;
  float pad;
};

struct ParticleParams {
  uint count;
  uint steps;
  uint seed;
  uint pad0;
  float dt;
  float time0;
  float speed;
  float pad1;
};

struct ParticleDraw {
  float2 viewport;  // device pixels
  float scale;      // device pixels per point
  float radius;     // points
  float4 colors[3]; // straight alpha
};

kernel void particles_seed(device Particle *particles [[buffer(0)]],
                           constant ParticleParams &params [[buffer(1)]],
                           uint id [[thread_position_in_grid]]) {
  if (id >= params.count) {
    return;
  }
  uint base = host_hash(id * 4u + params.seed * 0x9e3779b9u);
  Particle p;
  p.pos = float2(host_rand01(base), host_rand01(base ^ 0x68bc21ebu));
  p.vel = float2(0.0);
  p.phase = host_rand01(base ^ 0x02e5be93u) * 6.2831853;
  p.hue = host_rand01(base ^ 0x967a889bu);
  p.size = 0.6 + 1.4 * host_rand01(base ^ 0x2c1b3c6du);
  p.pad = 0.0;
  particles[id] = p;
}

kernel void particles_step(device Particle *particles [[buffer(0)]],
                           constant ParticleParams &params [[buffer(1)]],
                           uint id [[thread_position_in_grid]]) {
  if (id >= params.count) {
    return;
  }
  Particle p = particles[id];
  float t = params.time0;
  for (uint s = 0; s < params.steps; s++) {
    float2 x = p.pos * 6.2831853;
    float angle = sin(x.x * 1.7 + t * 0.6 + p.phase) + cos(x.y * 2.3 - t * 0.4) +
                  sin((x.x + x.y) * 0.9 + t * 0.3);
    float2 flow = float2(cos(angle * 1.7), sin(angle * 1.7)) * params.speed;
    p.vel = mix(p.vel, flow, 0.08);
    p.pos = fract(p.pos + p.vel * params.dt);
    t += params.dt;
  }
  particles[id] = p;
}

struct ParticleVertexOut {
  float4 position [[position]];
  float2 local;
  float4 color;
};

vertex ParticleVertexOut particle_vertex(uint vertex_id [[vertex_id]],
                                         uint instance_id [[instance_id]],
                                         const device Particle *particles [[buffer(0)]],
                                         constant ParticleDraw &draw [[buffer(1)]]) {
  Particle p = particles[instance_id];
  float2 corner = float2(float(vertex_id & 1u), float((vertex_id >> 1) & 1u)) * 2.0 - 1.0;
  float radius = p.size * draw.radius * draw.scale;
  float2 pixel = p.pos * draw.viewport + corner * radius;
  float2 ndc = pixel / draw.viewport * float2(2.0, -2.0) + float2(-1.0, 1.0);
  float h = p.hue * 3.0;
  float4 color = h < 1.0 ? mix(draw.colors[0], draw.colors[1], h)
               : h < 2.0 ? mix(draw.colors[1], draw.colors[2], h - 1.0)
                         : mix(draw.colors[2], draw.colors[0], h - 2.0);
  return ParticleVertexOut{float4(ndc, 0.0, 1.0), corner, color};
}

fragment float4 particle_fragment(ParticleVertexOut input [[stage_in]]) {
  float r = length(input.local);
  float a = saturate(1.0 - r);
  a = a * a * input.color.a;
  return float4(input.color.rgb * a, a);
}
