//! Running and waiting counts from a local inference server's Prometheus
//! body. Doctor and the spawn lane walk read the same metric names through
//! this one parser; the two crates share no other dependency.

/// Queue load by engine metric name: Splash `splash_frontend_active` and
/// `_waiting`, Infernix `infernix_requests_running` and `_waiting`.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Load {
    pub running: Option<f64>,
    pub waiting: Option<f64>,
    pub full: bool,
}

pub fn parse_load(body: &str) -> Load {
    let read = |names: &[&str]| {
        body.lines().find_map(|line| {
            let (name, value) = line.split_once(' ')?;
            names
                .contains(&name)
                .then(|| value.trim().parse::<f64>().ok())
                .flatten()
        })
    };
    let running = read(&["splash_frontend_active", "infernix_requests_running"]);
    let waiting = read(&["splash_frontend_waiting", "infernix_requests_waiting"]);
    Load {
        running,
        waiting,
        full: waiting.is_some_and(|w| w > 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_above_zero_reads_full() {
        let load = parse_load("splash_frontend_active 8\nsplash_frontend_waiting 2\n");
        assert_eq!(load.running, Some(8.0));
        assert_eq!(load.waiting, Some(2.0));
        assert!(load.full);
    }

    #[test]
    fn infernix_names_and_an_empty_queue_read_not_full() {
        let load = parse_load("infernix_requests_running 1\ninfernix_requests_waiting 0\n");
        assert!(!load.full);
        assert_eq!(parse_load("up 1\n").waiting, None);
    }
}
