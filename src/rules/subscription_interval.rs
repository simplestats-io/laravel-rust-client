//! The values are the wire format of the payment endpoint, the backend validates against them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubscriptionInterval {
    Month,
    Quarter,
    Year,
}

impl SubscriptionInterval {
    pub const ALL: [Self; 3] = [Self::Month, Self::Quarter, Self::Year];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Quarter => "quarter",
            Self::Year => "year",
        }
    }

    /// The length of one billing period in months.
    pub const fn months(self) -> u32 {
        match self {
            Self::Month => 1,
            Self::Quarter => 3,
            Self::Year => 12,
        }
    }

    /// Maps a provider's billing cycle (`month` x 3, `years` x 1, ...) to an interval. Cycles
    /// without a matching interval (weekly, every six months, ...) return `None`, so the payment is
    /// tracked as a one-time payment.
    pub fn from_billing_cycle(unit: Option<&str>, count: u32) -> Option<Self> {
        let unit = unit.unwrap_or_default().to_lowercase();
        let months = match unit.trim_end_matches('s') {
            "month" => count,
            "year" => count.checked_mul(12)?,
            _ => return None,
        };

        Self::ALL.into_iter().find(|interval| interval.months() == months)
    }
}

impl std::fmt::Display for SubscriptionInterval {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_wire_values_and_period_lengths() {
        let values: Vec<(&str, u32)> = SubscriptionInterval::ALL
            .iter()
            .map(|interval| (interval.as_str(), interval.months()))
            .collect();

        assert_eq!(values, [("month", 1), ("quarter", 3), ("year", 12)]);
        assert_eq!(
            serde_json::to_string(&SubscriptionInterval::Quarter).unwrap(),
            "\"quarter\""
        );
    }

    #[test]
    fn maps_a_billing_cycle_to_its_interval() {
        let cases = [
            (Some("month"), 1, Some(SubscriptionInterval::Month)),
            (Some("months"), 3, Some(SubscriptionInterval::Quarter)),
            (Some("month"), 12, Some(SubscriptionInterval::Year)),
            (Some("Year"), 1, Some(SubscriptionInterval::Year)),
            (Some("week"), 1, None),
            (Some("month"), 6, None),
            (Some("year"), 2, None),
            (None, 1, None),
        ];

        for (unit, count, expected) in cases {
            assert_eq!(
                SubscriptionInterval::from_billing_cycle(unit, count),
                expected,
                "{unit:?} x {count}"
            );
        }
    }
}
