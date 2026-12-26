//! Paired estimates with bootstrap intervals

use serde::Serialize;

use crate::noise;

const RESAMPLES: u64 = 20_000;
const SEED: u64 = 0x1dea_5eed;

/// Median and extremes of one variant
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Spread {
    /// Middle value, or the mean of the two middle values
    pub median: f64,
    /// Smallest value
    pub min: f64,
    /// Largest value
    pub max: f64,
}

/// Median of a paired quantity with its uncertainty
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Estimate {
    /// Median over the pairs
    pub median: f64,
    /// Lower end of the 95% percentile bootstrap interval
    pub low: f64,
    /// Upper end of the 95% percentile bootstrap interval
    pub high: f64,
}

/// Comparison of two variants over independent pairs
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    /// Number of independent pairs
    pub pairs: usize,
    /// Values of the baseline
    pub baseline: Spread,
    /// Values of the candidate
    pub candidate: Spread,
    /// `(candidate / baseline - 1) * 100` within each pair
    pub overhead_percent: Estimate,
    /// `candidate - baseline` within each pair
    pub difference: Estimate,
}

/// Compares pairs of a baseline and a candidate value, or returns `None` without any pair
///
/// Both estimates resample whole pairs, because the two runs of a pair share the state of the host
pub fn compare(pairs: &[(f64, f64)]) -> Option<Comparison> {
    let overheads = pairs.iter().map(|(a, b)| (b / a - 1.0) * 100.0).collect();
    let differences = pairs.iter().map(|(a, b)| b - a).collect();

    Some(Comparison {
        pairs: pairs.len(),
        baseline: spread(pairs.iter().map(|(baseline, _)| *baseline).collect())?,
        candidate: spread(pairs.iter().map(|(_, candidate)| *candidate).collect())?,
        overhead_percent: estimate(overheads)?,
        difference: estimate(differences)?,
    })
}

/// Summarizes the values of one variant, or returns `None` without any value
pub fn spread(mut values: Vec<f64>) -> Option<Spread> {
    values.sort_unstable_by(f64::total_cmp);

    Some(Spread {
        median: middle(&values)?,
        min: *values.first()?,
        max: *values.last()?,
    })
}

/// Returns the median, or `None` without any value
pub fn median(values: Vec<f64>) -> Option<f64> {
    spread(values).map(|spread| spread.median)
}

fn middle(sorted: &[f64]) -> Option<f64> {
    let upper = *sorted.get(sorted.len() / 2)?;

    Some(if sorted.len().is_multiple_of(2) {
        (sorted[sorted.len() / 2 - 1] + upper) / 2.0
    } else {
        upper
    })
}

/// Percentile bootstrap of the median with a fixed seed, so a report can be reproduced
fn estimate(values: Vec<f64>) -> Option<Estimate> {
    let count = values.len() as u64;
    let median = median(values.clone())?;
    let mut medians = (0..RESAMPLES)
        .map(|resample| {
            let mut drawn = (0..count)
                .map(|draw| values[(noise(SEED, resample * count + draw) % count) as usize])
                .collect::<Vec<_>>();
            drawn.sort_unstable_by(f64::total_cmp);
            middle(&drawn)
        })
        .collect::<Option<Vec<_>>>()?;
    medians.sort_unstable_by(f64::total_cmp);
    let quantile = |part: f64| medians[((medians.len() - 1) as f64 * part).round() as usize];

    Some(Estimate {
        median,
        low: quantile(0.025),
        high: quantile(0.975),
    })
}
