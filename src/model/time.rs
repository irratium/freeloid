use super::*;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimeAxis {
    tempos: Vec<(i32, f64, f64)>,
    pub meters: Vec<Meter>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Meter {
    pub tick: i32,
    pub bar: i32,
    pub numerator: u8,
    pub denominator: u8,
}
impl Meter {
    pub fn beat(self) -> i32 {
        1920 / self.denominator.max(1) as i32
    }
    pub fn length(self) -> i32 {
        self.beat() * self.numerator.max(1) as i32
    }
    pub fn at(self, tick: i32) -> (i32, i32, i32) {
        let rel = tick.saturating_sub(self.tick);
        (
            self.bar + rel.div_euclid(self.length()),
            rel.rem_euclid(self.length()) / self.beat(),
            rel.rem_euclid(self.beat()),
        )
    }
    pub fn bar_tick(self, bar: i32) -> i32 {
        self.tick
            .saturating_add((bar - self.bar).saturating_mul(self.length()))
    }
}

impl Project {
    pub fn axis(&self) -> TimeAxis {
        let mut axis = TimeAxis {
            tempos: vec![(0, 0., 125. / self.bpm.clamp(30., 300.))],
            meters: vec![Meter {
                tick: 0,
                bar: 0,
                numerator: self.time_signature_numerator,
                denominator: self.time_signature_denominator,
            }],
        };
        for (&tick, &bpm) in &self.tempos {
            let ms = axis.ms(tick as f64);
            axis.tempos.push((tick, ms, 125. / bpm.clamp(30., 300.)));
        }
        for (&bar, &(numerator, denominator)) in &self.meters {
            let tick = axis.meters.last().unwrap().bar_tick(bar);
            axis.meters.push(Meter {
                bar,
                tick,
                numerator,
                denominator,
            });
        }
        axis
    }
    pub fn bpm_at(&self, tick: i32) -> f64 {
        self.tempos
            .range(..=tick)
            .next_back()
            .map_or(self.bpm, |(_, b)| *b)
    }
    pub fn bpm_mut(&mut self, tick: i32) -> &mut f64 {
        self.tempos
            .range_mut(..=tick)
            .next_back()
            .map_or(&mut self.bpm, |(_, b)| b)
    }
    pub fn set_tempo(&mut self, tick: i32, bpm: f64) {
        if tick <= 0 {
            self.bpm = bpm;
        } else {
            self.tempos.insert(tick, bpm);
        }
    }
    pub fn set_meter(&mut self, bar: i32, num: u8, den: u8) {
        if bar <= 0 {
            self.time_signature_numerator = num;
            self.time_signature_denominator = den;
        } else {
            self.meters.insert(bar, (num, den));
        }
    }
}
impl TimeAxis {
    pub fn meter(&self, tick: i32) -> Meter {
        self.meters[self
            .meters
            .partition_point(|m| m.tick <= tick)
            .saturating_sub(1)]
    }
    pub fn ms(&self, tick: f64) -> f64 {
        let (start, ms, step) = self.tempos[self
            .tempos
            .partition_point(|v| v.0 as f64 <= tick)
            .saturating_sub(1)];
        ms + (tick - start as f64) * step
    }
    pub fn tick(&self, ms: f64) -> f64 {
        let (start, base, step) =
            self.tempos[self.tempos.partition_point(|v| v.1 <= ms).saturating_sub(1)];
        start as f64 + (ms - base) / step
    }
    pub fn elapsed(&self, start: i32, end: i32) -> f32 {
        (self.ms(end as f64) - self.ms(start as f64)) as f32
    }
    pub fn frame(&self, tick: i32, rate: u32) -> u64 {
        (self.ms(tick as f64) * rate as f64 / 1000.).round() as u64
    }
}
