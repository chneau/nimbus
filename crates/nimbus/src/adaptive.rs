use std::time::{Duration, Instant};

use xcloud::device_info::Resolution;
use xcloud::stream::NetworkStats;

const BAD_STREAK: u8 = 3;
const GOOD_STREAK: u8 = 10;
const COOLDOWN: Duration = Duration::from_secs(10);
const MIN_BITRATE_BPS: u32 = 2_000_000;

const TIERS: [Resolution; 5] = [
    Resolution::P720,
    Resolution::P720Hq,
    Resolution::P1080,
    Resolution::P1080Hq,
    Resolution::P1440,
];

pub struct Adaptation {
    pub resolution: Option<Resolution>,
    pub bitrate: Option<u32>,
}

pub struct AdaptiveQuality {
    tier: Resolution,
    cap_bps: Option<u32>,
    target_bps: u32,
    current_bps: u32,
    bad: u8,
    good: u8,
    last_change: Instant,
}

impl AdaptiveQuality {
    pub fn new(tier: Resolution, now: Instant, cap_bps: Option<u32>) -> Self {
        let tier = tier.base().with_high_bitrate(tier.high_bitrate());
        let target_bps = capped_bitrate(tier, cap_bps);
        Self {
            tier,
            cap_bps,
            target_bps,
            current_bps: target_bps,
            bad: 0,
            good: 0,
            last_change: now - COOLDOWN,
        }
    }

    pub fn tier(&self) -> Resolution {
        self.tier
    }

    pub fn bitrate(&self) -> u32 {
        self.current_bps
    }

    pub fn observe(&mut self, net: &NetworkStats, now: Instant) -> Option<Adaptation> {
        let Some(rtt) = net.rtt_ms else {
            self.bad = 0;
            self.good = 0;
            return None;
        };
        if net.video_kbps <= 0.0 {
            self.bad = 0;
            self.good = 0;
            return None;
        }
        let bad = net.loss_percent > 2.0 || net.jitter_ms > 40.0 || rtt > 180.0;
        let good = net.loss_percent < 0.5 && net.jitter_ms < 15.0 && rtt < 100.0;
        if bad {
            self.bad = self.bad.saturating_add(1);
            self.good = 0;
        } else if good {
            self.good = self.good.saturating_add(1);
            self.bad = 0;
        } else {
            self.bad = 0;
            self.good = 0;
        }
        if now.duration_since(self.last_change) < COOLDOWN {
            return None;
        }
        let mut resolution = None;
        let mut bitrate = None;
        if self.bad >= BAD_STREAK {
            self.bad = 0;
            self.good = 0;
            self.last_change = now;
            if let Some(lower) = lower_tier(self.tier) {
                self.tier = lower;
                resolution = Some(lower);
                self.target_bps = capped_bitrate(lower, self.cap_bps);
                self.current_bps = self.target_bps.min(self.current_bps);
                bitrate = Some(self.current_bps);
            } else if self.current_bps > MIN_BITRATE_BPS {
                self.current_bps = (self.current_bps * 3 / 4).max(MIN_BITRATE_BPS);
                bitrate = Some(self.current_bps);
            }
        } else if self.good >= GOOD_STREAK {
            self.good = 0;
            self.bad = 0;
            self.last_change = now;
            if self.current_bps < self.target_bps {
                self.current_bps = (self.current_bps * 5 / 4).min(self.target_bps);
                bitrate = Some(self.current_bps);
            } else if let Some(higher) = higher_tier(self.tier) {
                self.tier = higher;
                resolution = Some(higher);
                self.target_bps = capped_bitrate(higher, self.cap_bps);
                self.current_bps = self.current_bps.min(self.target_bps);
                bitrate = Some(self.current_bps);
            }
        }
        (resolution.is_some() || bitrate.is_some()).then_some(Adaptation {
            resolution,
            bitrate,
        })
    }
}

fn capped_bitrate(resolution: Resolution, cap_bps: Option<u32>) -> u32 {
    let base = base_bitrate(resolution);
    cap_bps.map_or(base, |cap| base.min(cap))
}

pub fn base_bitrate(resolution: Resolution) -> u32 {
    match resolution {
        Resolution::P720 => 5_000_000,
        Resolution::P720Hq => 10_000_000,
        Resolution::P1080 => 10_000_000,
        Resolution::P1080Hq => 20_000_000,
        Resolution::P1440 => 30_000_000,
    }
}

fn tier_index(resolution: Resolution) -> usize {
    TIERS
        .iter()
        .position(|tier| *tier == resolution)
        .unwrap_or(2)
}

fn lower_tier(resolution: Resolution) -> Option<Resolution> {
    let index = tier_index(resolution);
    (index > 0).then(|| TIERS[index - 1])
}

fn higher_tier(resolution: Resolution) -> Option<Resolution> {
    let index = tier_index(resolution);
    (index + 1 < TIERS.len()).then(|| TIERS[index + 1])
}
