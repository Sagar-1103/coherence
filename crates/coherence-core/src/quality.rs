use std::time::{Duration, Instant};

use coherence_protocol::ResolutionOption;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityTarget {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
}

impl Default for QualityTarget {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fps: 30,
            bitrate_bps: 2_500_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityPolicy {
    pub target: QualityTarget,
    #[serde(default)]
    pub auto_adapt: bool,
    #[serde(default = "default_true")]
    pub thermal_guard: bool,
    #[serde(default)]
    pub match_vcam_res: bool,
}

fn default_true() -> bool {
    true
}

impl Default for QualityPolicy {
    fn default() -> Self {
        Self {
            target: QualityTarget::default(),
            auto_adapt: false,
            thermal_guard: true,
            match_vcam_res: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct QualityEvalInput<'a> {
    pub now: Instant,
    pub streaming: bool,
    pub rtt_ms: Option<u32>,
    pub queue_drops: u32,
    pub actual_fps: f32,
    pub thermal_warning: bool,
    pub vcam_requested: Option<(u32, u32, u32)>,
    pub supported_resolutions: &'a [ResolutionOption],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityDecision {
    pub effective: QualityTarget,
    pub abr_active: bool,
    pub thermal_throttled: bool,
    pub changed: bool,
}

const TIER_LADDER: &[(u32, u32, u32, u32)] = &[
    // (width, height, fps, min_bitrate_bps)
    (848, 480, 30, 1_000_000),
    (1280, 720, 30, 1_600_000),
    (1280, 720, 60, 2_800_000),
    (1920, 1080, 30, 3_000_000),
    (1920, 1080, 60, 5_500_000),
    (2560, 1440, 30, 7_500_000),
    (3840, 2160, 30, 11_000_000),
];

fn tier_min_bitrate(width: u32, height: u32, fps: u32) -> u32 {
    for &(tw, th, tfps, min_bps) in TIER_LADDER {
        if width <= tw && height <= th && fps <= tfps {
            return min_bps;
        }
    }
    1_000_000
}

fn step_down_tier(width: u32, height: u32, fps: u32) -> Option<(u32, u32, u32)> {
    // Prefer halving FPS at 1080p/720p before dropping spatial resolution.
    if fps > 30 {
        return Some((width, height, 30));
    }
    match height {
        2160.. => Some((2560, 1440, 30)),
        1440.. => Some((1920, 1080, 30)),
        1080.. => Some((1280, 720, 30)),
        720.. => Some((848, 480, 30)),
        _ => None,
    }
}

fn step_up_tier(cur: (u32, u32, u32), ceiling: (u32, u32, u32)) -> Option<(u32, u32, u32)> {
    let cur_rank = cur.0 * cur.1 * cur.2;
    for &(tw, th, tfps, _) in TIER_LADDER {
        let rank = tw * th * tfps;
        if rank > cur_rank && tw <= ceiling.0 && th <= ceiling.1 && tfps <= ceiling.2 {
            return Some((tw, th, tfps));
        }
    }
    if cur != ceiling && ceiling.0 * ceiling.1 * ceiling.2 > cur_rank {
        return Some(ceiling);
    }
    None
}

fn cap_to_supported(
    desired: QualityTarget,
    supported: &[ResolutionOption],
) -> QualityTarget {
    if supported.is_empty() {
        return desired;
    }
    if supported
        .iter()
        .any(|opt| opt.width == desired.width && opt.height == desired.height && opt.fps >= desired.fps)
    {
        return desired;
    }
    let best = supported
        .iter()
        .filter(|opt| opt.width <= desired.width && opt.height <= desired.height)
        .max_by_key(|opt| opt.width * opt.height * opt.fps.min(desired.fps))
        .or_else(|| supported.iter().min_by_key(|opt| opt.width * opt.height));
    if let Some(opt) = best {
        QualityTarget {
            width: opt.width,
            height: opt.height,
            fps: desired.fps.min(opt.fps.max(30)),
            bitrate_bps: desired.bitrate_bps,
        }
    } else {
        desired
    }
}

fn cap_to_vcam_request(target: QualityTarget, req: (u32, u32, u32)) -> QualityTarget {
    let (vw, vh, vfps) = req;
    if vw < 320 || vh < 240 {
        return target;
    }
    let long_edge = vw.max(vh);
    let (cap_w, cap_h) = match long_edge {
        0..=864 => (848, 480),
        865..=1280 => (1280, 720),
        1281..=1920 => (1920, 1080),
        1921..=2560 => (2560, 1440),
        _ => (3840, 2160),
    };
    let cap_fps = if vfps > 0 { target.fps.min(vfps) } else { target.fps };
    let (w, h) = if cap_w < target.width && cap_h < target.height {
        (cap_w, cap_h)
    } else {
        (target.width, target.height)
    };
    let orig_px = (target.width as u64 * target.height as u64).max(1);
    let new_px = (w as u64 * h as u64).max(1);
    let scaled_bps = if new_px < orig_px {
        ((target.bitrate_bps as u64 * new_px) / orig_px)
            .clamp(1_200_000, target.bitrate_bps as u64) as u32
    } else {
        target.bitrate_bps
    };
    QualityTarget {
        width: w,
        height: h,
        fps: cap_fps.max(30),
        bitrate_bps: scaled_bps.min(target.bitrate_bps),
    }
}

pub struct QualityController {
    policy: QualityPolicy,
    effective: QualityTarget,
    last_applied: Option<QualityTarget>,
    thermal_throttled: bool,
    warm_since: Option<Instant>,
    cool_since: Option<Instant>,
    abr_bitrate_bps: u32,
    abr_cap_size: Option<(u32, u32, u32)>,
    last_step_down: Option<Instant>,
    floor_congested_since: Option<Instant>,
    healthy_since: Option<Instant>,
}

impl QualityController {
    pub fn new(policy: QualityPolicy) -> Self {
        Self {
            policy,
            effective: policy.target,
            last_applied: None,
            thermal_throttled: false,
            warm_since: None,
            cool_since: None,
            abr_bitrate_bps: policy.target.bitrate_bps,
            abr_cap_size: None,
            last_step_down: None,
            floor_congested_since: None,
            healthy_since: None,
        }
    }

    pub fn update_policy(&mut self, policy: QualityPolicy) {
        let target_changed = self.policy.target != policy.target;
        self.policy = policy;
        if !policy.auto_adapt || target_changed {
            self.abr_bitrate_bps = policy.target.bitrate_bps;
            self.abr_cap_size = None;
            self.floor_congested_since = None;
            self.healthy_since = None;
        }
        if !policy.thermal_guard {
            self.thermal_throttled = false;
            self.warm_since = None;
            self.cool_since = None;
        }
    }

    pub fn reset_applied(&mut self, applied: Option<QualityTarget>) {
        self.last_applied = applied;
        if let Some(a) = applied {
            self.effective = a;
        }
    }

    pub fn evaluate(&mut self, input: QualityEvalInput<'_>) -> QualityDecision {
        // 1. User target capped optionally to Virtual Camera consumer's requested size.
        let mut ceiling = self.policy.target;
        if self.policy.match_vcam_res {
            if let Some(req) = input.vcam_requested {
                ceiling = cap_to_vcam_request(ceiling, req);
            }
        }
        ceiling = cap_to_supported(ceiling, input.supported_resolutions);

        // 2. Thermal guard hysteresis.
        if self.policy.thermal_guard && input.streaming {
            if input.thermal_warning {
                self.cool_since = None;
                let warm_start = *self.warm_since.get_or_insert(input.now);
                if input.now.duration_since(warm_start) >= Duration::from_secs(6) {
                    self.thermal_throttled = true;
                }
            } else {
                self.warm_since = None;
                if self.thermal_throttled {
                    let cool_start = *self.cool_since.get_or_insert(input.now);
                    if input.now.duration_since(cool_start) >= Duration::from_secs(30) {
                        self.thermal_throttled = false;
                        self.cool_since = None;
                    }
                }
            }
        } else if !self.policy.thermal_guard || !input.streaming {
            self.warm_since = None;
            if !input.thermal_warning {
                self.thermal_throttled = false;
                self.cool_since = None;
            }
        }

        if self.thermal_throttled {
            ceiling.fps = ceiling.fps.min(30);
            if let Some(warm_start) = self.warm_since {
                if input.now.duration_since(warm_start) >= Duration::from_secs(18) && ceiling.height > 720 {
                    if let Some((dw, dh, dfps)) = step_down_tier(ceiling.width, ceiling.height, ceiling.fps) {
                        ceiling.width = dw;
                        ceiling.height = dh;
                        ceiling.fps = dfps;
                    }
                    ceiling.bitrate_bps = ceiling.bitrate_bps.min(3_500_000);
                }
            } else {
                ceiling.bitrate_bps = ceiling.bitrate_bps.min(4_500_000);
            }
            ceiling = cap_to_supported(ceiling, input.supported_resolutions);
        }

        // 3. Adaptive bitrate / resolution (Auto mode).
        let mut desired = ceiling;
        let mut abr_active = false;
        if self.policy.auto_adapt && input.streaming {
            let (cur_w, cur_h, cur_fps) = self
                .abr_cap_size
                .map(|(aw, ah, afps)| (aw.min(ceiling.width), ah.min(ceiling.height), afps.min(ceiling.fps)))
                .unwrap_or((ceiling.width, ceiling.height, ceiling.fps));
            let tier_min = tier_min_bitrate(cur_w, cur_h, cur_fps);
            self.abr_bitrate_bps = self.abr_bitrate_bps.clamp(tier_min.min(ceiling.bitrate_bps), ceiling.bitrate_bps);

            let rtt_high = input.rtt_ms.is_some_and(|r| r > 110);
            let fps_low = input.actual_fps > 1.5 && input.actual_fps < (cur_fps as f32) * 0.72;
            let congested = rtt_high || input.queue_drops > 0 || fps_low;

            let healthy = input.rtt_ms.unwrap_or(20) <= 45
                && input.queue_drops == 0
                && (input.actual_fps <= 0.1 || input.actual_fps >= (cur_fps as f32) * 0.88);

            if congested {
                self.healthy_since = None;
                let can_step = self
                    .last_step_down
                    .is_none_or(|t| input.now.duration_since(t) >= Duration::from_secs(4));

                if self.abr_bitrate_bps > tier_min {
                    self.floor_congested_since = None;
                    if can_step {
                        let reduced = ((self.abr_bitrate_bps as u64 * 72) / 100) as u32;
                        self.abr_bitrate_bps = reduced.max(tier_min);
                        self.last_step_down = Some(input.now);
                    }
                } else {
                    let floor_start = *self.floor_congested_since.get_or_insert(input.now);
                    let res_cooldown = self
                        .last_step_down
                        .is_none_or(|t| input.now.duration_since(t) >= Duration::from_secs(12));
                    if input.now.duration_since(floor_start) >= Duration::from_secs(6) && res_cooldown {
                        if let Some((dw, dh, dfps)) = step_down_tier(cur_w, cur_h, cur_fps) {
                            self.abr_cap_size = Some((dw, dh, dfps));
                            self.abr_bitrate_bps = tier_min_bitrate(dw, dh, dfps).max(1_200_000).min(ceiling.bitrate_bps);
                            self.last_step_down = Some(input.now);
                            self.floor_congested_since = None;
                        }
                    }
                }
            } else {
                self.floor_congested_since = None;
                if healthy {
                    let healthy_start = *self.healthy_since.get_or_insert(input.now);
                    let elapsed = input.now.duration_since(healthy_start);
                    if self.abr_bitrate_bps < ceiling.bitrate_bps && elapsed >= Duration::from_secs(18) {
                        let raised = ((self.abr_bitrate_bps as u64 * 125) / 100) as u32;
                        self.abr_bitrate_bps = raised.min(ceiling.bitrate_bps);
                        self.healthy_since = Some(input.now);
                    } else if let Some((aw, ah, afps)) = self.abr_cap_size {
                        if elapsed >= Duration::from_secs(40) {
                            if let Some((uw, uh, ufps)) = step_up_tier((aw, ah, afps), (ceiling.width, ceiling.height, ceiling.fps)) {
                                if uw >= ceiling.width && uh >= ceiling.height && ufps >= ceiling.fps {
                                    self.abr_cap_size = None;
                                } else {
                                    self.abr_cap_size = Some((uw, uh, ufps));
                                }
                                self.abr_bitrate_bps = self.abr_bitrate_bps.max(tier_min_bitrate(uw, uh, ufps)).min(ceiling.bitrate_bps);
                                self.healthy_since = Some(input.now);
                            }
                        }
                    }
                } else {
                    self.healthy_since = None;
                }
            }

            let (fw, fh, ffps) = self
                .abr_cap_size
                .map(|(aw, ah, afps)| (aw.min(ceiling.width), ah.min(ceiling.height), afps.min(ceiling.fps)))
                .unwrap_or((ceiling.width, ceiling.height, ceiling.fps));
            desired = cap_to_supported(
                QualityTarget {
                    width: fw,
                    height: fh,
                    fps: ffps,
                    bitrate_bps: self.abr_bitrate_bps.min(ceiling.bitrate_bps),
                },
                input.supported_resolutions,
            );
            abr_active = desired.width < ceiling.width
                || desired.height < ceiling.height
                || desired.fps < ceiling.fps
                || desired.bitrate_bps < ceiling.bitrate_bps;
        } else {
            self.abr_cap_size = None;
            self.abr_bitrate_bps = ceiling.bitrate_bps;
        }

        let changed = self.last_applied != Some(desired);
        if changed && input.streaming {
            self.last_applied = Some(desired);
        }
        self.effective = desired;

        QualityDecision {
            effective: desired,
            abr_active,
            thermal_throttled: self.thermal_throttled,
            changed: changed && input.streaming,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abr_cuts_bitrate_then_steps_resolution_and_recovers() {
        let target = QualityTarget {
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate_bps: 6_000_000,
        };
        let mut ctrl = QualityController::new(QualityPolicy {
            target,
            auto_adapt: true,
            thermal_guard: false,
            match_vcam_res: false,
        });
        let t0 = Instant::now();
        ctrl.reset_applied(Some(target));

        // Congestion cuts bitrate first without dropping 1080p.
        let d1 = ctrl.evaluate(QualityEvalInput {
            now: t0 + Duration::from_secs(5),
            streaming: true,
            rtt_ms: Some(150),
            queue_drops: 2,
            actual_fps: 29.0,
            thermal_warning: false,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        assert!(d1.changed);
        assert!(d1.abr_active);
        assert_eq!(d1.effective.height, 1080);
        assert!(d1.effective.bitrate_bps < 6_000_000);

        // Drive bitrate down to 1080p floor and sustain congestion past 6s+12s cooldowns.
        let mut latest = d1;
        for sec in [10, 15, 22, 30, 38] {
            latest = ctrl.evaluate(QualityEvalInput {
                now: t0 + Duration::from_secs(sec),
                streaming: true,
                rtt_ms: Some(160),
                queue_drops: 1,
                actual_fps: 18.0,
                thermal_warning: false,
                vcam_requested: None,
                supported_resolutions: &[],
            });
        }
        assert_eq!(latest.effective.height, 720);

        // Sustained clean connection recovers bitrate then 1080p.
        let r1 = ctrl.evaluate(QualityEvalInput {
            now: t0 + Duration::from_secs(60),
            streaming: true,
            rtt_ms: Some(15),
            queue_drops: 0,
            actual_fps: 30.0,
            thermal_warning: false,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        assert!(!r1.changed); // start healthy timer
        let r2 = ctrl.evaluate(QualityEvalInput {
            now: t0 + Duration::from_secs(105),
            streaming: true,
            rtt_ms: Some(15),
            queue_drops: 0,
            actual_fps: 30.0,
            thermal_warning: false,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        assert!(r2.effective.bitrate_bps >= 2_000_000);
    }

    #[test]
    fn thermal_guard_throttles_60fps_then_cools_down() {
        let target = QualityTarget {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_bps: 4_500_000,
        };
        let mut ctrl = QualityController::new(QualityPolicy {
            target,
            auto_adapt: false,
            thermal_guard: true,
            match_vcam_res: false,
        });
        let t0 = Instant::now();
        ctrl.reset_applied(Some(target));

        let warm1 = ctrl.evaluate(QualityEvalInput {
            now: t0,
            streaming: true,
            rtt_ms: Some(10),
            queue_drops: 0,
            actual_fps: 60.0,
            thermal_warning: true,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        assert!(!warm1.thermal_throttled);

        let warm2 = ctrl.evaluate(QualityEvalInput {
            now: t0 + Duration::from_secs(7),
            streaming: true,
            rtt_ms: Some(10),
            queue_drops: 0,
            actual_fps: 60.0,
            thermal_warning: true,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        assert!(warm2.thermal_throttled);
        assert_eq!(warm2.effective.fps, 30);

        let _cool_start = ctrl.evaluate(QualityEvalInput {
            now: t0 + Duration::from_secs(10),
            streaming: true,
            rtt_ms: Some(10),
            queue_drops: 0,
            actual_fps: 30.0,
            thermal_warning: false,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        let cool_done = ctrl.evaluate(QualityEvalInput {
            now: t0 + Duration::from_secs(45),
            streaming: true,
            rtt_ms: Some(10),
            queue_drops: 0,
            actual_fps: 30.0,
            thermal_warning: false,
            vcam_requested: None,
            supported_resolutions: &[],
        });
        assert!(!cool_done.thermal_throttled);
        assert_eq!(cool_done.effective.fps, 60);
    }

    #[test]
    fn match_vcam_caps_to_smaller_consumer_size() {
        let target = QualityTarget {
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate_bps: 8_000_000,
        };
        let mut ctrl = QualityController::new(QualityPolicy {
            target,
            auto_adapt: false,
            thermal_guard: false,
            match_vcam_res: true,
        });
        let d = ctrl.evaluate(QualityEvalInput {
            now: Instant::now(),
            streaming: true,
            rtt_ms: None,
            queue_drops: 0,
            actual_fps: 30.0,
            thermal_warning: false,
            vcam_requested: Some((1280, 720, 30)),
            supported_resolutions: &[],
        });
        assert_eq!(d.effective.width, 1280);
        assert_eq!(d.effective.height, 720);
        assert!(d.effective.bitrate_bps < 8_000_000);
    }
}
