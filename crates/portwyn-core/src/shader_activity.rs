//! Host renderer observations; these never change guest Vulkan results.
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::TimingHistogram;

pub const PIPELINE_EVENT_PREFIX: &str = "PORTWYN_PIPELINE_EVENT:";
pub const RENDERER_ACTIVITY_PREFIX: &str = "PORTWYN_RENDERER_ACTIVITY:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineEvent {
    pub context: u32,
    pub worker: u32,
    pub operation: u64,
    pub count: u32,
    /// Only present when every pipeline returned valid Vulkan feedback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hits: Option<u32>,
    pub begin: bool,
    pub host_ns: u64,
    pub result: i32,
    #[serde(default)]
    pub thread: Option<u64>,
    #[serde(default)]
    pub ring: Option<u64>,
    #[serde(default)]
    pub timestamp_ns: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompilerPath {
    Msc,
    // A restored MSL recipe selects the same stages. KK reports reason
    // "none" on a cache hit because no conversion failed this time.
    #[serde(alias = "msl-cache")]
    Msl,
    MetaMsl,
    Failed,
}

/// KK's category for a converter-to-MSL fallback (patch 0217 adds the
/// specific ones; older drivers report only the first five). An unknown
/// future category counts as `Other` rather than dropping the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompilerReason {
    None,
    Worker,
    TransformFeedback,
    Unsupported,
    GeometryTessellation,
    SampleShading,
    MetalPipeline,
    BufferAddress,
    ResourceEmulation,
    VertexInput,
    DescriptorLayout,
    Builtin,
    Conversion,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderCompileEvent {
    pub worker: u32,
    pub thread: u64,
    pub path: CompilerPath,
    pub stages: u32,
    pub reason: CompilerReason,
    #[serde(default)]
    pub future: Option<u64>,
}

impl ShaderCompileEvent {
    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        let (_, payload) = line.split_once("PORTWYN_SHADER_COMPILE:")?;
        let mut event: Self = serde_json::from_str(payload).ok()?;
        event.future = event.future.filter(|id| *id != 0);
        (event.worker > 0 && event.thread > 0 && event.stages > 0).then_some(event)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipelineFuturePhase {
    Enqueue,
    Begin,
    End,
    Wait,
    Ready,
    FirstSkip,
    Discard,
    Retire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineFutureEvent {
    pub worker: u32,
    pub id: u64,
    pub creator_thread: u64,
    pub thread: u64,
    pub phase: PipelineFuturePhase,
    pub count: u32,
    pub result: i32,
    pub elapsed_ns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metal_build_ns: Option<u64>,
    pub timestamp_ns: u64,
    #[serde(default, rename = "use", skip_serializing_if = "Option::is_none")]
    pub usage: Option<PipelineUse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PipelineWaitReason {
    Ready,
    Compute,
    Meta,
    OcclusionPrecise,
    OcclusionBoolean,
    PipelineStatistics,
    Xfb,
    BoundedTimeout,
    SkipDisabled,
    TargetNotRepeated,
    SkipPending,
    OtherCaller,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineUse {
    pub reason: PipelineWaitReason,
    pub command_buffer: u64,
    pub recording: u64,
    pub draw: u64,
    /// Meta, precise occlusion, boolean occlusion, statistics, XFB bits.
    pub queries: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineWaitCounts {
    pub count: u64,
    pub total_ns: u64,
    pub max_ns: u64,
    pub over_50_ms: u64,
    pub over_100_ms: u64,
}

impl PipelineFutureEvent {
    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        let (_, payload) = line.split_once("PORTWYN_PIPELINE_FUTURE:")?;
        let event: Self = serde_json::from_str(payload).ok()?;
        (event.worker > 0
            && event.id > 0
            && event.creator_thread > 0
            && event.thread > 0
            && event.count > 0)
            .then_some(event)
    }
}

/// Stage selections, including cache hits. These are not compiler invocations.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompileCounts {
    /// Per-renderer observations copied into the session's performance
    /// fields. Keep these out of the separately serialized compiler object.
    #[serde(skip)]
    pub pipeline_creations: Option<u64>,
    #[serde(skip)]
    pub pipeline_cache_hits: Option<u64>,
    #[serde(skip)]
    pub pipeline_cache_misses: Option<u64>,
    // Keep cumulative renderer snapshots cheap to copy between log ingress
    // and Home. Allocate only for phases that actually ran.
    #[serde(skip)]
    pub compile_conversion: Option<Arc<TimingHistogram>>,
    #[serde(skip)]
    pub compile_metal_build: Option<Arc<TimingHistogram>>,
    #[serde(skip)]
    pub msl_fallbacks: Option<u64>,
    /// The renderer emits one first-skip per affected pipeline future,
    /// even if the same missing shader affects many draws or frames.
    #[serde(skip)]
    pub pipeline_first_skips: Option<u64>,
    pub msc: u64,
    pub msl: u64,
    pub meta_msl: u64,
    pub failed: u64,
    pub worker_fallback: u64,
    pub transform_feedback_fallback: u64,
    pub unsupported_fallback: u64,
    pub other_fallback: u64,
    /// Every fallback by its specific category; the four fields above keep
    /// their original grouping for older dashboards.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fallback_reasons: std::collections::BTreeMap<CompilerReason, u64>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub first_use_waits: std::collections::BTreeMap<PipelineWaitReason, PipelineWaitCounts>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub first_uses_ready: u64,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // Serde skip hooks require a reference.
fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl CompileCounts {
    pub fn observe_completion(&mut self, event: PipelineFutureEvent) {
        if event.phase != PipelineFuturePhase::End || event.result != 0 {
            return;
        }
        for (histogram, duration) in [
            (&mut self.compile_conversion, event.conversion_ns),
            (&mut self.compile_metal_build, event.metal_build_ns),
        ] {
            if let Some(ns) = duration
                && ns > 0
                && ns <= event.elapsed_ns
            {
                Arc::make_mut(histogram.get_or_insert_default()).observe_us(ns.div_ceil(1000));
            }
        }
    }

    pub fn add_delta(&mut self, current: &Self, previous: &Self) {
        for (total, value, old) in [
            (
                &mut self.compile_conversion,
                &current.compile_conversion,
                &previous.compile_conversion,
            ),
            (
                &mut self.compile_metal_build,
                &current.compile_metal_build,
                &previous.compile_metal_build,
            ),
        ] {
            if let Some(value) = value {
                match old {
                    Some(old) if Arc::ptr_eq(value, old) => {}
                    Some(old) => {
                        Arc::make_mut(total.get_or_insert_default()).merge_delta(value, old);
                    }
                    None if total.is_none() => *total = Some(Arc::clone(value)),
                    None => Arc::make_mut(total.get_or_insert_default()).merge(value),
                }
            }
        }
        for (total, value, old) in [
            (
                &mut self.pipeline_first_skips,
                current.pipeline_first_skips,
                previous.pipeline_first_skips,
            ),
            (
                &mut self.pipeline_creations,
                current.pipeline_creations,
                previous.pipeline_creations,
            ),
            (
                &mut self.pipeline_cache_hits,
                current.pipeline_cache_hits,
                previous.pipeline_cache_hits,
            ),
            (
                &mut self.pipeline_cache_misses,
                current.pipeline_cache_misses,
                previous.pipeline_cache_misses,
            ),
            (
                &mut self.msl_fallbacks,
                current.msl_fallbacks,
                previous.msl_fallbacks,
            ),
        ] {
            if let Some(value) = value {
                let delta = value.saturating_sub(old.unwrap_or_default());
                *total = Some(total.unwrap_or_default().saturating_add(delta));
            }
        }
        macro_rules! add {
            ($($field:ident),+) => { $(self.$field = self.$field.saturating_add(current.$field.saturating_sub(previous.$field));)+ };
        }
        add!(
            msc,
            msl,
            meta_msl,
            failed,
            worker_fallback,
            transform_feedback_fallback,
            unsupported_fallback,
            other_fallback
        );
        self.first_uses_ready = self.first_uses_ready.saturating_add(
            current
                .first_uses_ready
                .saturating_sub(previous.first_uses_ready),
        );
        for (reason, stages) in &current.fallback_reasons {
            let old = previous.fallback_reasons.get(reason).copied().unwrap_or(0);
            let total = self.fallback_reasons.entry(*reason).or_default();
            *total = total.saturating_add(stages.saturating_sub(old));
        }
        for (reason, current) in &current.first_use_waits {
            let old = previous
                .first_use_waits
                .get(reason)
                .cloned()
                .unwrap_or_default();
            let total = self.first_use_waits.entry(*reason).or_default();
            total.count = total
                .count
                .saturating_add(current.count.saturating_sub(old.count));
            total.total_ns = total
                .total_ns
                .saturating_add(current.total_ns.saturating_sub(old.total_ns));
            total.max_ns = total.max_ns.max(current.max_ns);
            total.over_50_ms = total
                .over_50_ms
                .saturating_add(current.over_50_ms.saturating_sub(old.over_50_ms));
            total.over_100_ms = total
                .over_100_ms
                .saturating_add(current.over_100_ms.saturating_sub(old.over_100_ms));
        }
    }

    pub fn observe_first_use(&mut self, event: PipelineFutureEvent) {
        match event.phase {
            PipelineFuturePhase::FirstSkip => {
                let skipped = self.pipeline_first_skips.get_or_insert(0);
                *skipped = skipped.saturating_add(1);
            }
            PipelineFuturePhase::Ready => {
                self.pipeline_first_skips.get_or_insert(0);
                self.first_uses_ready = self.first_uses_ready.saturating_add(1);
            }
            PipelineFuturePhase::Wait => {
                self.pipeline_first_skips.get_or_insert(0);
                let reason = event
                    .usage
                    .map_or(PipelineWaitReason::Unknown, |usage| usage.reason);
                let value = self.first_use_waits.entry(reason).or_default();
                value.count = value.count.saturating_add(1);
                value.total_ns = value.total_ns.saturating_add(event.elapsed_ns);
                value.max_ns = value.max_ns.max(event.elapsed_ns);
                value.over_50_ms = value
                    .over_50_ms
                    .saturating_add(u64::from(event.elapsed_ns > 50_000_000));
                value.over_100_ms = value
                    .over_100_ms
                    .saturating_add(u64::from(event.elapsed_ns > 100_000_000));
            }
            _ => {}
        }
    }

    pub fn observe(&mut self, event: ShaderCompileEvent) {
        let n = u64::from(event.stages);
        if matches!(event.path, CompilerPath::Msc | CompilerPath::Msl) {
            let fallbacks = self.msl_fallbacks.get_or_insert(0);
            if event.path == CompilerPath::Msl && event.reason != CompilerReason::None {
                *fallbacks = fallbacks.saturating_add(n);
            }
        }
        let count = match event.path {
            CompilerPath::Msc => &mut self.msc,
            CompilerPath::Msl => &mut self.msl,
            CompilerPath::MetaMsl => &mut self.meta_msl,
            CompilerPath::Failed => &mut self.failed,
        };
        *count = count.saturating_add(n);
        let legacy = match event.reason {
            CompilerReason::None => return,
            CompilerReason::Worker => &mut self.worker_fallback,
            CompilerReason::TransformFeedback => &mut self.transform_feedback_fallback,
            CompilerReason::Unsupported | CompilerReason::GeometryTessellation => {
                &mut self.unsupported_fallback
            }
            _ => &mut self.other_fallback,
        };
        *legacy = legacy.saturating_add(n);
        let specific = self.fallback_reasons.entry(event.reason).or_default();
        *specific = specific.saturating_add(n);
    }
}

impl PipelineEvent {
    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        let (_, payload) = line.split_once(PIPELINE_EVENT_PREFIX)?;
        let event: Self = serde_json::from_str(payload).ok()?;
        (event.context > 0 && event.worker > 0 && event.operation > 0).then_some(event)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RendererActivityKind {
    Created,
    Destroyed,
    Waiting,
    Resumed,
    Frame,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RendererActivity {
    pub context: u32,
    pub kind: RendererActivityKind,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub ring: u8,
    #[serde(default)]
    pub fence: u64,
    #[serde(default)]
    pub command: u32,
}

impl RendererActivity {
    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        let (_, payload) = line.split_once(RENDERER_ACTIVITY_PREFIX)?;
        let event: Self = serde_json::from_str(payload).ok()?;
        (event.name.len() <= 512 && !event.name.chars().any(char::is_control)).then_some(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_futures_accumulate_only_completed_work_once() {
        let line = r#"PORTWYN_PIPELINE_FUTURE:{"worker":7,"id":12,"creator_thread":9,"thread":11,"phase":"end","count":2,"result":0,"elapsed_ns":9000000,"timestamp_ns":123,"conversion_ns":5200000,"metal_build_ns":700000}"#;
        let first = PipelineFutureEvent::from_log_line(line).unwrap();
        let mut renderer = CompileCounts::default();
        renderer.observe_completion(first);
        let previous = renderer.clone();
        let mut session = CompileCounts::default();
        session.add_delta(&renderer, &CompileCounts::default());
        renderer.observe_completion(PipelineFutureEvent {
            conversion_ns: Some(0),
            metal_build_ns: Some(300_000),
            ..first
        });
        renderer.observe_completion(PipelineFutureEvent {
            result: -4,
            ..first
        });
        session.add_delta(&renderer, &previous);
        session.add_delta(&renderer, &renderer);
        let conversion = session
            .compile_conversion
            .as_ref()
            .unwrap()
            .summary()
            .unwrap();
        let metal = session
            .compile_metal_build
            .as_ref()
            .unwrap()
            .summary()
            .unwrap();
        assert_eq!((conversion.samples, conversion.total_us), (1, 5200));
        assert_eq!(
            (metal.samples, metal.total_us, metal.maximum_us),
            (2, 1000, 700)
        );
        let payload = serde_json::to_value(session).unwrap();
        assert!(payload.get("compile_conversion").is_none());
        assert!(payload.get("compile_metal_build").is_none());
    }

    #[test]
    fn restored_msl_stages_do_not_repeat_the_original_fallback() {
        let mut counts = CompileCounts::default();
        for (path, reason) in [("msl", "geometry-tessellation"), ("msl-cache", "none")] {
            let line = format!(
                r#"PORTWYN_SHADER_COMPILE:{{"worker":42,"thread":17,"path":"{path}","stages":4,"reason":"{reason}","future":1}}"#
            );
            counts.observe(ShaderCompileEvent::from_log_line(&line).unwrap());
        }
        assert_eq!(counts.msl, 8);
        assert_eq!(counts.msl_fallbacks, Some(4));
        assert_eq!(counts.unsupported_fallback, 4);
        assert_eq!(counts.fallback_reasons.len(), 1);
    }

    #[test]
    fn fallback_categories_keep_legacy_totals_and_survive_new_names() {
        let event = |reason: &str| {
            ShaderCompileEvent::from_log_line(&format!(
                "PORTWYN_SHADER_COMPILE:{{\"worker\":9,\"thread\":3,\"path\":\"msl\",\"stages\":2,\"reason\":\"{reason}\",\"future\":0}}"
            ))
            .expect("compile event")
        };
        let mut counts = CompileCounts::default();
        for reason in [
            "sample-shading",
            "geometry-tessellation",
            "unsupported",
            "worker",
            "a-future-category",
        ] {
            counts.observe(event(reason));
        }
        assert_eq!(event("a-future-category").reason, CompilerReason::Other);
        assert_eq!(
            (
                counts.msl,
                counts.unsupported_fallback,
                counts.other_fallback,
                counts.worker_fallback
            ),
            (10, 4, 4, 2)
        );
        assert_eq!(counts.fallback_reasons[&CompilerReason::SampleShading], 2);
        assert_eq!(
            counts.fallback_reasons[&CompilerReason::GeometryTessellation],
            2
        );
        let json = serde_json::to_value(&counts).unwrap();
        assert_eq!(json["fallback_reasons"]["sample-shading"], 2);
        let mut total = CompileCounts::default();
        total.add_delta(&counts, &CompileCounts::default());
        total.add_delta(&counts, &counts);
        assert_eq!(total.fallback_reasons, counts.fallback_reasons);
        assert_eq!(total.msl_fallbacks, Some(10));
        assert!(json.get("msl_fallbacks").is_none());
        let old: CompileCounts = serde_json::from_value(serde_json::json!({
            "msc": 1, "msl": 0, "meta_msl": 0, "failed": 0, "worker_fallback": 0,
            "transform_feedback_fallback": 0, "unsupported_fallback": 0, "other_fallback": 0
        }))
        .unwrap();
        assert!(old.fallback_reasons.is_empty());
    }

    #[test]
    fn first_use_reasons_round_trip_and_history_deltas_do_not_recount() {
        let line = "PORTWYN_PIPELINE_FUTURE:".to_owned()
            + &serde_json::json!({
                "worker":42,"id":7,"creator_thread":1,"thread":1,
                "phase":"wait","count":2,"result":0,"elapsed_ns":120_000_000,
                "timestamp_ns":200_000_000,
                "use":{"reason":"occlusion-precise","command_buffer":123,
                       "recording":9,"draw":2,"queries":10}
            })
            .to_string();
        let event = PipelineFutureEvent::from_log_line(&line).unwrap();
        assert_eq!(
            event.usage.unwrap().reason,
            PipelineWaitReason::OcclusionPrecise
        );
        assert_eq!(event.usage.unwrap().queries, 10);
        let mut current = CompileCounts::default();
        current.observe_first_use(event);
        let mut recorded = CompileCounts::default();
        recorded.add_delta(&current, &CompileCounts::default());
        recorded.add_delta(&current, &current);
        let waits = &recorded.first_use_waits[&PipelineWaitReason::OcclusionPrecise];
        assert_eq!(waits.count, 1);
        assert_eq!(waits.total_ns, 120_000_000);
        assert_eq!(waits.max_ns, 120_000_000);
        assert_eq!((waits.over_50_ms, waits.over_100_ms), (1, 1));
        current.observe_first_use(PipelineFutureEvent {
            phase: PipelineFuturePhase::Ready,
            elapsed_ns: 0,
            ..event
        });
        recorded.add_delta(&current, &recorded.clone());
        assert_eq!(recorded.first_uses_ready, 1);
        assert_eq!(recorded.pipeline_first_skips, Some(0));
        let previous = current.clone();
        current.observe_first_use(PipelineFutureEvent {
            phase: PipelineFuturePhase::FirstSkip,
            elapsed_ns: 0,
            ..event
        });
        recorded.add_delta(&current, &previous);
        recorded.add_delta(&current, &current);
        assert_eq!(recorded.pipeline_first_skips, Some(1));
        assert_eq!(recorded.first_uses_ready, 1);
        assert_eq!(
            recorded.first_use_waits[&PipelineWaitReason::OcclusionPrecise].count,
            1
        );
        // Removing optional metadata must retain an explicitly unknown reason.
        let mut json: serde_json::Value =
            serde_json::from_str(line.split_once(':').unwrap().1).unwrap();
        json.as_object_mut().unwrap().remove("use");
        let old =
            PipelineFutureEvent::from_log_line(&format!("PORTWYN_PIPELINE_FUTURE:{json}")).unwrap();
        assert!(old.usage.is_none());
        let mut legacy_counts = CompileCounts::default();
        legacy_counts.observe_first_use(old);
        assert_eq!(
            legacy_counts.first_use_waits[&PipelineWaitReason::Unknown].count,
            1
        );
    }

    #[test]
    fn atomic_worker_record_survives_an_interleaved_parent_diagnostic() {
        let event = PipelineEvent {
            context: 2,
            worker: 42,
            operation: 10,
            count: 1,
            cache_hits: None,
            begin: true,
            host_ns: 0,
            result: 0,
            thread: None,
            ring: None,
            timestamp_ns: None,
        };
        let line = format!(
            "PORTWYN_FENCE_TRACE context=2 ring={PIPELINE_EVENT_PREFIX}{}",
            serde_json::to_string(&event).unwrap()
        );
        assert_eq!(PipelineEvent::from_log_line(&line), Some(event));
    }

    #[test]
    fn host_events_reject_malformed_or_ambiguous_records() {
        assert!(PipelineEvent::from_log_line("PORTWYN_PIPELINE_EVENT:{}").is_none());
        assert!(
            RendererActivity::from_log_line(
                "PORTWYN_RENDERER_ACTIVITY:{\"context\":21,\"kind\":\"hung\"}"
            )
            .is_none()
        );
        assert!(
            RendererActivity::from_log_line(
                "PORTWYN_RENDERER_ACTIVITY:{\"context\":21,\"kind\":\"waiting\"}"
            )
            .is_some()
        );
    }
}
