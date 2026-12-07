//! Property-based invariant tests (`PTL-AT-20`) covering frame/input epoch races,
//! multi-reader GPU lease exclusion, origin/partition isolation, and monotonic
//! revision/generation fencing.

use platinum_core::browser::{
    AlphaMode, CoBrowseCoordinator, CoBrowseMode, ColorSpace, DispatchRefusal, FrameGeneration,
    FrameImportError, FrameLeasePool, FrameOrientation, FrameSurfaceDescriptor,
    FrameTransferTelemetry, PixelFormat, ProducerState, TargetDescriptor, TelegraphedIntent,
    check_origin_partition_access,
};
use platinum_core::identity::{
    AgentId, BrowserPageId, BrowserPartitionId, ContentSelector, PresentationId, ProcessGeneration,
    ResizeGeneration, ViewGeneration,
};
use platinum_core::ids::{RequestId, RunId};
use proptest::prelude::*;

fn frame_desc(
    view_gen: u64,
    proc_gen: u64,
    resize_gen: u64,
    frame_seq: u64,
) -> FrameSurfaceDescriptor {
    FrameSurfaceDescriptor {
        page_id: BrowserPageId::new("prop-page"),
        format: PixelFormat::Bgra8Premultiplied,
        alpha: AlphaMode::Premultiplied,
        orientation: FrameOrientation::TopDown,
        color_space: ColorSpace::Srgb,
        physical_width: 640,
        physical_height: 480,
        device_scale: 2.0,
        generation: FrameGeneration {
            view_generation: ViewGeneration(view_gen),
            process_generation: ProcessGeneration(proc_gen),
            resize_generation: ResizeGeneration(resize_gen),
            frame_seq,
        },
        producer_state: ProducerState::Ready,
        telemetry: FrameTransferTelemetry {
            cpu_copies: 1,
            gpu_copies: 0,
            bytes_transferred: 640 * 480 * 4,
            decode_us: 100,
        },
    }
}

proptest! {
    /// Any frame whose view, process, or resize generation trails the pool's
    /// expected generation MUST be rejected and never become the active sample.
    #[test]
    fn prop_stale_frame_generation_always_rejected(
        view_bumps in 0u64..5,
        proc_bumps in 0u64..5,
        resize_bumps in 0u64..5,
        cand_view in 1u64..7,
        cand_proc in 1u64..7,
        cand_resize in 1u64..7,
    ) {
        let mut pool = FrameLeasePool::new(3);
        for _ in 0..view_bumps { pool.bump_view_generation(); }
        for _ in 0..proc_bumps { pool.bump_process_generation(); }
        for _ in 0..resize_bumps { pool.bump_resize_generation(); }

        let (exp_v, exp_p, exp_r) = pool.expected_generation();
        let slot = pool.begin_producer_write().expect("free slot");
        let res = pool.commit_producer_frame(slot, frame_desc(cand_view, cand_proc, cand_resize, 1));
        let is_stale = cand_view < exp_v.value()
            || cand_proc < exp_p.value()
            || cand_resize < exp_r.value();

        if is_stale {
            let stale_rejected = matches!(res, Err(FrameImportError::StaleGeneration { .. }));
            prop_assert!(stale_rejected, "expected StaleGeneration, got {:?}", res);
            prop_assert_eq!(pool.rejected_stale_frames(), 1);
        } else {
            prop_assert!(res.is_ok());
            let (lease, desc) = pool
                .acquire_reader_lease(PresentationId::new("pane"))
                .expect("lease ready");
            prop_assert_eq!(desc.generation.view_generation.value(), cand_view);
            pool.release_reader_lease(lease).expect("release");
        }
    }

    /// Under arbitrary sequences of reader leases and releases across N readers,
    /// producer acquisition NEVER returns a slot that has active readers.
    #[test]
    fn prop_multi_reader_lease_never_overwritten_by_producer(
        ops in prop::collection::vec(0u8..4, 1..60)
    ) {
        let mut pool = FrameLeasePool::new(2);
        let mut seq = 1u64;
        let mut leases = Vec::new();

        for op in ops {
            match op {
                0 => {
                    if let Ok(slot) = pool.begin_producer_write() {
                        prop_assert_eq!(pool.slot_reader_count(slot), 0);
                        let (v, p, r) = pool.expected_generation();
                        pool.commit_producer_frame(
                            slot,
                            frame_desc(v.value(), p.value(), r.value(), seq),
                        )
                        .expect("commit");
                        seq += 1;
                    }
                }
                1 => {
                    if let Ok((lease, _)) =
                        pool.acquire_reader_lease(PresentationId::new(format!("reader-{seq}")))
                    {
                        leases.push(lease);
                    }
                }
                2 => {
                    if let Some(lease) = leases.pop() {
                        pool.release_reader_lease(lease).expect("release");
                    }
                }
                _ => {
                    prop_assert_eq!(pool.total_active_readers(), leases.len());
                }
            }
        }
        while let Some(lease) = leases.pop() {
            pool.release_reader_lease(lease).expect("cleanup");
        }
        prop_assert_eq!(pool.total_active_readers(), 0);
    }

    /// Any human takeover, navigation, resize, or process restart between observation
    /// and dispatch MUST reject the stale agent dispatch.
    #[test]
    fn prop_cobrowse_fence_rejects_any_stale_race(
        race_kind in 0u8..4,
    ) {
        let mut coord = CoBrowseCoordinator::new(
            BrowserPageId::new("p1"),
            PresentationId::new("pane"),
            10,
        );
        coord.set_mode(
            CoBrowseMode::Pair,
            Some((AgentId::new("theo"), Some(RunId::new("run-1")))),
            PresentationId::new("pane"),
            15,
        );
        let fence = coord.observe_fresh();
        let intent = TelegraphedIntent {
            intent_id: RequestId::new("req-1"),
            agent_id: AgentId::new("theo"),
            page_id: BrowserPageId::new("p1"),
            target: TargetDescriptor {
                target_id: "t1".into(),
                role: "button".into(),
                label: "Go".into(),
                selector: ContentSelector::DomSelector {
                    css: "#go".into(),
                    text_offset: None,
                },
                bounding_box: None,
            },
            present_tense_summary: "Clicking Go".into(),
            requires_approval: false,
            fence,
            created_at_ms: 20,
        };
        coord.telegraph_intent(intent.clone());

        match race_kind {
            0 => {
                coord.human_input_interrupt(PresentationId::new("pane"), 25);
                let res = coord.begin_agent_dispatch(&intent.intent_id, 30);
                prop_assert!(matches!(res, Err(DispatchRefusal::HumanDriveMode)));
            }
            1 => {
                coord.on_navigation();
                let res = coord.begin_agent_dispatch(&intent.intent_id, 30);
                let ok = matches!(res, Err(DispatchRefusal::NavigationGenerationStale { .. }));
                prop_assert!(ok, "expected NavigationGenerationStale, got {:?}", res);
            }
            2 => {
                coord.on_viewport_resize();
                let res = coord.begin_agent_dispatch(&intent.intent_id, 30);
                let ok = matches!(res, Err(DispatchRefusal::ResizeGenerationStale { .. }));
                prop_assert!(ok, "expected ResizeGenerationStale, got {:?}", res);
            }
            _ => {
                coord.on_process_restart();
                let res = coord.begin_agent_dispatch(&intent.intent_id, 30);
                prop_assert!(matches!(
                    res,
                    Err(DispatchRefusal::FreshObservationRequired | DispatchRefusal::NotTelegraphed(_))
                ));
            }
        }
    }

    /// Cross-partition access or privileged local schemes MUST always be refused.
    #[test]
    fn prop_origin_and_partition_isolation_holds(
        p1 in "[a-z]{3,8}",
        p2 in "[a-z]{3,8}",
        scheme in prop_oneof![Just("file://"), Just("theorem://"), Just("platinum-internal://"), Just("https://")],
    ) {
        let from = BrowserPartitionId::new(p1.clone());
        let to = BrowserPartitionId::new(p2.clone());
        let url = format!("{scheme}example.test/doc");
        let res = check_origin_partition_access(&from, &to, &url);
        if scheme != "https://" || p1 != p2 {
            prop_assert!(res.is_err());
        } else {
            prop_assert!(res.is_ok());
        }
    }
}
