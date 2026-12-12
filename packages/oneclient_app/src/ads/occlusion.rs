use std::time::{Duration, Instant};

const HIDE_AFTER: Duration = Duration::from_secs(10);
const SHOW_AFTER: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    fn clip(&self, to: &Self) -> Option<Self> {
        let area = Self {
            left: self.left.max(to.left),
            top: self.top.max(to.top),
            right: self.right.min(to.right),
            bottom: self.bottom.min(to.bottom),
        };
        (area.left < area.right && area.top < area.bottom).then_some(area)
    }
}

fn visible(target: Area, above: &[Area], screens: &[Area]) -> i64 {
    let clip = |areas: &[Area]| -> Vec<Area> {
        areas.iter().filter_map(|area| area.clip(&target)).collect()
    };
    let (above, screens) = (clip(above), clip(screens));
    let all = || above.iter().chain(&screens);
    let mut xs: Vec<i32> = all().flat_map(|a| [a.left, a.right]).collect();
    let mut ys: Vec<i32> = all().flat_map(|a| [a.top, a.bottom]).collect();
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();

    let mut seen = 0i64;
    for x in xs.windows(2) {
        for y in ys.windows(2) {
            let within = |areas: &[Area]| areas.iter().any(|a| a.contains(x[0], y[0]));
            if within(&screens) && !within(&above) {
                seen += i64::from(x[1] - x[0]) * i64::from(y[1] - y[0]);
            }
        }
    }
    seen
}

fn size(area: Area) -> i64 {
    i64::from(area.right - area.left) * i64::from(area.bottom - area.top)
}

pub fn half_covered(target: Area, above: &[Area], screens: &[Area]) -> bool {
    visible(target, above, screens) * 2 <= size(target)
}

pub fn mostly_off(target: Area, screens: &[Area]) -> bool {
    visible(target, &[], screens) * 2 < size(target)
}

#[derive(Default)]
pub struct Occlusion {
    pub hidden: bool,
    changing_since: Option<Instant>,
}

impl Occlusion {
    pub fn pause(&mut self) {
        self.changing_since = None;
    }

    pub fn update(&mut self, covered: bool, now: Instant) {
        if covered == self.hidden {
            self.changing_since = None;
            return;
        }
        let since = *self.changing_since.get_or_insert(now);
        let delay = if covered { HIDE_AFTER } else { SHOW_AFTER };
        if now.duration_since(since) >= delay {
            self.hidden = covered;
            self.changing_since = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_the_union_and_waits_before_switching() {
        let area = |left, top, right, bottom| Area {
            left,
            top,
            right,
            bottom,
        };
        let ad = area(0, 0, 100, 100);
        let third = area(-50, 0, 30, 100);
        let screen = [area(0, 0, 1000, 1000)];
        assert!(!half_covered(ad, &[], &screen));
        assert!(!half_covered(ad, &[third, third], &screen));
        assert!(half_covered(ad, &[third, area(20, 0, 50, 100)], &screen));

        let (left, right) = (area(-900, 0, 20, 1000), area(20, 0, 1000, 1000));
        assert!(!mostly_off(ad, &screen));
        assert!(!mostly_off(ad, &[left, right]));
        assert!(mostly_off(ad, &[left]));
        assert!(!mostly_off(ad, &[area(50, 0, 1000, 1000)]));
        assert!(mostly_off(ad, &[area(51, 0, 1000, 1000)]));
        assert!(half_covered(ad, &[third], &[area(0, 0, 70, 1000)]));

        let at = Instant::now();
        let secs = |n| at + Duration::from_secs(n);
        let mut state = Occlusion::default();
        state.update(true, at);
        state.update(true, secs(9));
        assert!(!state.hidden);
        state.update(false, secs(9));
        state.update(true, secs(10));
        assert!(!state.hidden);
        state.update(true, secs(20));
        assert!(state.hidden);
        state.update(false, secs(20));
        assert!(state.hidden);
        state.update(false, secs(21));
        assert!(!state.hidden);

        state.update(true, secs(30));
        state.pause();
        state.update(true, secs(41));
        assert!(!state.hidden);
    }
}
