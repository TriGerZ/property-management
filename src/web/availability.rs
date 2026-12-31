//! Contiguous availability intervals for the lease date picker.

use chrono::NaiveDate;
use sqlx::FromRow;

#[derive(Clone, Copy, FromRow)]
pub(super) struct OccupiedPeriod {
    pub(super) start_on: NaiveDate,
    pub(super) end_on: Option<NaiveDate>,
}

impl OccupiedPeriod {
    pub(super) fn label(&self) -> String {
        match self.end_on {
            Some(end) => format!(
                "du {} au {}",
                self.start_on.format("%d/%m/%Y"),
                end.format("%d/%m/%Y")
            ),
            None => format!(
                "depuis le {} (sans fin renseignée)",
                self.start_on.format("%d/%m/%Y")
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
}

impl Window {
    pub(super) fn contains(&self, date: NaiveDate) -> bool {
        self.start.is_none_or(|start| date >= start) && self.end.is_none_or(|end| date <= end)
    }

    pub(super) fn min(&self) -> String {
        self.start.map_or(String::new(), |date| date.to_string())
    }

    pub(super) fn max(&self) -> String {
        self.end.map_or(String::new(), |date| date.to_string())
    }

    pub(super) fn label(&self) -> String {
        match (self.start, self.end) {
            (None, None) => "Toutes les dates".into(),
            (None, Some(end)) => format!("Jusqu’au {}", end.format("%d/%m/%Y")),
            (Some(start), None) => format!("À partir du {}", start.format("%d/%m/%Y")),
            (Some(start), Some(end)) => format!(
                "Du {} au {}",
                start.format("%d/%m/%Y"),
                end.format("%d/%m/%Y")
            ),
        }
    }
}

pub(super) fn free_windows(occupied: &[OccupiedPeriod]) -> Vec<Window> {
    let mut occupied = occupied.to_vec();
    occupied.sort_by_key(|period| period.start_on);
    let mut windows = vec![];
    let mut next = None;
    for period in occupied {
        if let Some(end) = period.start_on.pred_opt()
            && next.is_none_or(|start| start <= end)
        {
            windows.push(Window {
                start: next,
                end: Some(end),
            });
        }
        let Some(end) = period.end_on else {
            return windows;
        };
        let Some(after) = end.succ_opt() else {
            return windows;
        };
        next = Some(next.map_or(after, |start: NaiveDate| start.max(after)));
    }
    windows.push(Window {
        start: next,
        end: None,
    });
    windows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(value: &str) -> NaiveDate {
        value.parse().unwrap()
    }

    fn period(start: &str, end: Option<&str>) -> OccupiedPeriod {
        OccupiedPeriod {
            start_on: date(start),
            end_on: end.map(date),
        }
    }

    #[test]
    fn inclusive_boundaries_and_disjoint_windows() {
        let windows = free_windows(&[
            period("2026-03-01", Some("2026-04-30")),
            period("2026-01-01", Some("2026-01-31")),
        ]);
        assert_eq!(windows.len(), 3);
        assert!(windows[0].contains(date("2025-12-31")));
        assert!(windows[1].contains(date("2026-02-01")));
        assert!(windows[1].contains(date("2026-02-28")));
        assert!(windows[2].contains(date("2026-05-01")));
        for day in ["2026-01-01", "2026-01-31", "2026-03-01", "2026-04-30"] {
            assert!(!windows.iter().any(|window| window.contains(date(day))));
        }
    }

    #[test]
    fn open_ended_and_adjacent_periods_leave_only_historical_availability() {
        let windows = free_windows(&[
            period("2026-01-01", Some("2026-01-31")),
            period("2026-02-01", None),
        ]);
        assert_eq!(windows.len(), 1);
        assert!(windows[0].contains(date("2025-12-31")));
        assert!(!windows[0].contains(date("2026-02-01")));
        assert!(!windows[0].contains(date("2030-01-01")));
        assert!(free_windows(&[])[0].contains(date("2030-01-01")));
    }
}
