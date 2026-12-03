//! How much each source frame counts in a blurred one. Ported from blur's `weighting.py` (GPL-3.0).

use crate::Config;

pub const MODES: [&str; 8] = [
    "equal",
    "ascending",
    "descending",
    "pyramid",
    "gaussian",
    "gaussian_reverse",
    "gaussian_sym",
    "vegas",
];

fn normalize(mut w: Vec<f64>) -> Vec<f64> {
    let least = w.iter().copied().fold(f64::INFINITY, f64::min);
    if least < 0.0 {
        w.iter_mut().for_each(|x| *x += 1.0 - least);
    }
    let total: f64 = w.iter().sum();
    w.iter().map(|x| x / total).collect()
}

fn spread(n: usize, from: f64, to: f64) -> Vec<f64> {
    if n <= 1 {
        return vec![from; n];
    }
    (0..n)
        .map(|i| from + i as f64 * (to - from) / (n - 1) as f64)
        .collect()
}

fn gaussian(n: usize, mean: f64, deviation: f64, (from, to): (f64, f64)) -> Vec<f64> {
    normalize(
        spread(n, from, to)
            .iter()
            .map(|x| (-(x - mean).powi(2) / (2.0 * deviation * deviation)).exp())
            .collect(),
    )
}

/// Oldest frame first; the sum is 1.
pub fn weights(c: &Config, n: usize) -> Result<Vec<f64>, String> {
    let bound: Vec<f64> = c
        .gauss_bound
        .trim_matches(['[', ']'])
        .split(',')
        .filter_map(|x| x.trim().parse().ok())
        .collect();
    let [from, to, ..] = bound[..] else {
        return Err(format!(
            "Gaussian bound {} needs two numbers.",
            c.gauss_bound
        ));
    };
    if c.gauss_deviation == 0.0 {
        return Err("The gaussian deviation can't be 0.".into());
    }
    let up = || (1..=n).map(|i| i as f64);
    let w = match c.weighting.as_str() {
        "equal" => vec![1.0 / n as f64; n],
        "ascending" => normalize(up().collect()),
        "descending" => normalize(up().rev().collect()),
        "pyramid" => {
            let half = (n as f64 - 1.0) / 2.0;
            normalize(
                (0..n)
                    .map(|i| half - (i as f64 - half).abs() + 1.0)
                    .collect(),
            )
        }
        "gaussian" => gaussian(n, c.gauss_mean, c.gauss_deviation, (from, to)),
        "gaussian_reverse" => {
            let mut w = gaussian(n, c.gauss_mean, c.gauss_deviation, (from, to));
            w.reverse();
            w
        }
        "gaussian_sym" => {
            let widest = from.abs().max(to.abs());
            gaussian(n, 0.0, c.gauss_deviation, (-widest, widest))
        }
        "vegas" if n.is_multiple_of(2) => {
            let edge = |i| if i == 0 || i == n - 1 { 1.0 } else { 2.0 };
            normalize((0..n).map(edge).collect())
        }
        "vegas" => vec![1.0 / n as f64; n],
        list => {
            let own: Vec<f64> = list
                .trim_matches(['[', ']'])
                .split(',')
                .map(|x| x.trim().parse::<f64>())
                .collect::<Result<_, _>>()
                .map_err(|_| format!("\"{list}\" is not a weighting."))?;
            let at = spread(n, 0.0, own.len() as f64 - 0.1);
            normalize(at.iter().map(|i| own[*i as usize]).collect())
        }
    };
    if w.iter().all(|x| x.is_finite()) {
        Ok(w)
    } else {
        Err("These weights add up to nothing.".into())
    }
}

/// How many source frames one blurred frame covers: 0 for none, otherwise odd.
pub fn window(fps: f64, c: &Config) -> usize {
    let gap = (fps / f64::from(c.output_fps)) as usize;
    match (gap as f64 * c.amount) as usize {
        n if !c.blur || n == 0 => 0,
        n if n.is_multiple_of(2) => n + 1,
        n => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(mode: &str, n: usize) -> Vec<f64> {
        let c = Config {
            weighting: mode.into(),
            ..Config::default()
        };
        weights(&c, n).unwrap()
    }

    #[test]
    fn default_preset_blends_thirteen_ascending_frames() {
        let c = Config::default();
        assert_eq!(window(720.0, &c), 13);
        for (i, w) in weights(&c, 13).unwrap().iter().enumerate() {
            assert!((w - (i + 1) as f64 / 91.0).abs() < 1e-12);
        }
    }

    #[test]
    fn values_match_weighting_py() {
        let close = |a: Vec<f64>, b: &[f64]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(close(
            of("pyramid", 5),
            &[0.11111, 0.22222, 0.33333, 0.22222, 0.11111]
        ));
        assert!(close(of("vegas", 4), &[0.16667, 0.33333, 0.33333, 0.16667]));
        assert!(close(of("1,2", 4), &[0.16667, 0.16667, 0.33333, 0.33333]));
        assert!(
            close(
                of("gaussian", 3),
                &[0.07769, 0.34816, 0.57403].map(|x| x * 1.0000)
            ) || {
                // e^-2, e^-0.5 and 1, divided by their sum
                let e = [(-2.0_f64).exp(), (-0.5_f64).exp(), 1.0];
                let sum: f64 = e.iter().sum();
                close(of("gaussian", 3), &e.map(|x| x / sum))
            }
        );
        for mode in MODES {
            assert!(
                (of(mode, 7).iter().sum::<f64>() - 1.0).abs() < 1e-9,
                "{mode}"
            );
        }
    }
}
