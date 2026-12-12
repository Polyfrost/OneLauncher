use std::time::{Duration, Instant};

const CLICK_TTL: Duration = Duration::from_secs(1);
const REQUEST_TTL: Duration = Duration::from_millis(500);
const LOG_INTERVAL: Duration = Duration::from_secs(60);
const OPEN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Gate {
    click: Option<Instant>,
    request: Option<(String, Instant)>,
    opened: Option<Instant>,
    refused: u32,
    logged: Option<Instant>,
}

impl Gate {
    pub fn click(&mut self, now: Instant) {
        self.click = Some(now);
    }

    pub fn request(&mut self, url: String, now: Instant) {
        if !is_web_url(&url) {
            self.refuse("has a disallowed scheme", now);
            return;
        }
        if self.request.replace((url, now)).is_some() {
            self.refuse("was replaced by a newer one", now);
        }
    }

    pub fn refuse(&mut self, reason: &str, now: Instant) {
        self.refused += 1;
        if self
            .logged
            .is_some_and(|at| now.duration_since(at) < LOG_INTERVAL)
        {
            return;
        }
        tracing::warn!(dropped = self.refused, "dropped an ad link that {reason}");
        self.refused = 0;
        self.logged = Some(now);
    }

    pub fn take(&mut self, now: Instant, evidence: impl FnOnce() -> bool) -> Option<String> {
        let (_, at) = self.request.as_ref()?;
        if now.duration_since(*at) > REQUEST_TTL {
            self.request = None;
            self.refuse("was not clicked", now);
            return None;
        }
        if !self
            .click
            .is_some_and(|at| now.duration_since(at) <= CLICK_TTL)
        {
            return None;
        }
        let (url, _) = self.request.take()?;
        self.click = None;
        let throttled = self
            .opened
            .is_some_and(|at| now.duration_since(at) < OPEN_INTERVAL);
        if throttled || !evidence() {
            self.refuse("failed the click checks", now);
            return None;
        }
        self.opened = Some(now);
        Some(url)
    }
}

fn is_web_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flood_of_refused_links_is_counted_not_logged_each_time() {
        let at = Instant::now();
        let mut gate = Gate::default();
        for _ in 0..500 {
            gate.request("steam://run/1".to_string(), at);
        }
        assert_eq!(gate.refused, 499);
        gate.refuse("was not clicked", at + LOG_INTERVAL);
        assert_eq!(gate.refused, 0);
    }

    #[test]
    fn opens_once_per_real_click() {
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        let url = || "https://example.com/".to_string();
        let mut gate = Gate::default();

        gate.request(url(), at);
        assert_eq!(gate.take(at, || true), None);
        gate.click(ms(400));
        assert_eq!(gate.take(ms(400), || true), Some(url()));

        gate.request(url(), ms(450));
        assert_eq!(gate.take(ms(450), || true), None);
        gate.click(ms(900));
        assert_eq!(gate.take(ms(900), || true), None);

        gate.click(ms(2000));
        gate.request(url(), ms(2100));
        assert_eq!(gate.take(ms(2100), || false), None);

        gate.click(ms(3000));
        gate.request(url(), ms(4100));
        assert_eq!(gate.take(ms(4100), || true), None);
        assert_eq!(gate.take(ms(4700), || true), None);

        gate.click(ms(6000));
        for bad in ["file:///c:/x.exe", "steam://run/1", "ms-settings:", "nope"] {
            gate.request(bad.to_string(), ms(6000));
            assert_eq!(gate.take(ms(6000), || true), None);
        }
    }
}
