//! Typed material values, exact minor-unit currency arithmetic, and explicit relationship kinds.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;

/// Error returned when parsing currency codes or numeric values at an input boundary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValueParseError {
    #[error("currency unit `{0}` must be a 3-letter ASCII code such as USD or EUR")]
    InvalidCurrency(String),
    #[error("`{0}` is not a valid number (expected e.g. 120 or 80.50)")]
    InvalidNumber(String),
    #[error("number `{0}` has more than 2 decimal places")]
    TooManyDecimals(String),
    #[error("number `{0}` is out of supported range")]
    OutOfRange(String),
    #[error("enter at least one number")]
    EmptyList,
    #[error("currency mismatch: expected {expected}, received {actual}")]
    CurrencyMismatch {
        expected: CurrencyCode,
        actual: CurrencyCode,
    },
}

/// Validated 3-letter uppercase ISO-style currency code (e.g. `USD`, `EUR`, `GBP`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CurrencyCode(String);

impl CurrencyCode {
    /// Parse and normalize a 3-letter ASCII currency code (`"usd"` -> `"USD"`).
    pub fn try_new(raw: impl AsRef<str>) -> Result<Self, ValueParseError> {
        let trimmed = raw.as_ref().trim().to_ascii_uppercase();
        if trimmed.len() == 3 && trimmed.bytes().all(|b| b.is_ascii_alphabetic()) {
            Ok(Self(trimmed))
        } else {
            Err(ValueParseError::InvalidCurrency(raw.as_ref().to_string()))
        }
    }

    pub fn usd() -> Self {
        Self("USD".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn symbol(&self) -> Option<&'static str> {
        match self.0.as_str() {
            "USD" => Some("$"),
            "EUR" => Some("€"),
            "GBP" => Some("£"),
            _ => None,
        }
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Exact monetary value stored in minor units (cents) to avoid floating-point drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoneyAmount {
    pub cents: i64,
    pub currency: CurrencyCode,
}

impl MoneyAmount {
    pub fn from_cents(cents: i64, currency: CurrencyCode) -> Self {
        Self { cents, currency }
    }

    pub fn from_whole(whole: i64, currency: CurrencyCode) -> Result<Self, ValueParseError> {
        let cents = whole
            .checked_mul(100)
            .ok_or_else(|| ValueParseError::OutOfRange(whole.to_string()))?;
        Ok(Self { cents, currency })
    }

    pub fn checked_add(&self, other: &Self) -> Result<Self, ValueParseError> {
        if self.currency != other.currency {
            return Err(ValueParseError::CurrencyMismatch {
                expected: self.currency.clone(),
                actual: other.currency.clone(),
            });
        }
        let cents = self
            .cents
            .checked_add(other.cents)
            .ok_or_else(|| ValueParseError::OutOfRange("overflow".to_string()))?;
        Ok(Self {
            cents,
            currency: self.currency.clone(),
        })
    }

    pub fn checked_sub(&self, other: &Self) -> Result<Self, ValueParseError> {
        if self.currency != other.currency {
            return Err(ValueParseError::CurrencyMismatch {
                expected: self.currency.clone(),
                actual: other.currency.clone(),
            });
        }
        let cents = self
            .cents
            .checked_sub(other.cents)
            .ok_or_else(|| ValueParseError::OutOfRange("overflow".to_string()))?;
        Ok(Self {
            cents,
            currency: self.currency.clone(),
        })
    }

    /// Format cleanly for human inspection (e.g. `250 USD`, `30 USD`, `12.50 USD`).
    pub fn format_human(&self) -> String {
        let sign = if self.cents < 0 { "-" } else { "" };
        let abs = self.cents.unsigned_abs();
        let whole = abs / 100;
        let rem = abs % 100;
        if rem == 0 {
            format!("{sign}{whole} {}", self.currency)
        } else {
            format!("{sign}{whole}.{rem:02} {}", self.currency)
        }
    }

    /// Format compact numeric string without unit (e.g. `120` or `80.50`).
    pub fn format_number(&self) -> String {
        format_cents_plain(self.cents)
    }
}

/// Format minor units as a plain decimal string without trailing `.00`.
pub fn format_cents_plain(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    let whole = abs / 100;
    let rem = abs % 100;
    if rem == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{rem:02}")
    }
}

/// Parse a user-entered decimal string (accepting optional `$`/`€`/`£` and commas) into exact cents.
pub fn parse_decimal_to_cents(raw: &str) -> Result<i64, ValueParseError> {
    let cleaned = raw
        .trim()
        .trim_start_matches(['$', '€', '£'])
        .replace(',', "");
    if cleaned.is_empty() {
        return Err(ValueParseError::InvalidNumber(raw.to_string()));
    }
    let (neg, digits) = if let Some(rest) = cleaned.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = cleaned.strip_prefix('+') {
        (false, rest)
    } else {
        (false, cleaned.as_str())
    };
    if digits.is_empty() {
        return Err(ValueParseError::InvalidNumber(raw.to_string()));
    }
    let mut parts = digits.split('.');
    let whole_str = parts.next().unwrap_or("");
    let frac_str = parts.next();
    if parts.next().is_some() {
        return Err(ValueParseError::InvalidNumber(raw.to_string()));
    }
    if whole_str.is_empty() && frac_str.is_none_or(str::is_empty) {
        return Err(ValueParseError::InvalidNumber(raw.to_string()));
    }
    if !whole_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ValueParseError::InvalidNumber(raw.to_string()));
    }
    let whole: i64 = if whole_str.is_empty() {
        0
    } else {
        whole_str
            .parse()
            .map_err(|_| ValueParseError::OutOfRange(raw.to_string()))?
    };
    let frac: i64 = match frac_str {
        None | Some("") => 0,
        Some(f) => {
            if !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ValueParseError::InvalidNumber(raw.to_string()));
            }
            match f.len() {
                1 => {
                    f.parse::<i64>()
                        .map_err(|_| ValueParseError::InvalidNumber(raw.to_string()))?
                        * 10
                }
                2 => f
                    .parse::<i64>()
                    .map_err(|_| ValueParseError::InvalidNumber(raw.to_string()))?,
                _ => return Err(ValueParseError::TooManyDecimals(raw.to_string())),
            }
        }
    };
    let abs_cents = whole
        .checked_mul(100)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(|| ValueParseError::OutOfRange(raw.to_string()))?;
    if neg {
        abs_cents
            .checked_neg()
            .ok_or_else(|| ValueParseError::OutOfRange(raw.to_string()))
    } else {
        Ok(abs_cents)
    }
}

/// Parse a comma- or newline-separated numeric list into exact minor units.
pub fn parse_numeric_list_to_cents(raw: &str) -> Result<Vec<i64>, ValueParseError> {
    let mut out = Vec::new();
    for token in raw
        .split([',', '\n', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push(parse_decimal_to_cents(token)?);
    }
    if out.is_empty() {
        return Err(ValueParseError::EmptyList);
    }
    Ok(out)
}

/// Declared data type for ports and material objects.
///
/// Extensible via [`ValueType::Custom`] so independent consumers (`GWB-MM-T08`) can define
/// domain-specific typed ports without modifying core.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "type_kind", rename_all = "snake_case")]
pub enum ValueType {
    /// Ordered list of currency amounts sharing one declared currency unit.
    CurrencyList,
    /// Single scalar currency amount with declared currency unit.
    CurrencyScalar,
    /// Text note or document (explicitly incompatible with numeric calculation inputs).
    TextDocument,
    /// Consumer-defined domain type (`GWB-MM-T08`, `EXT-010`).
    Custom { type_id: String, label: String },
}

impl ValueType {
    pub fn human_label(&self) -> &str {
        match self {
            Self::CurrencyList => "Numeric list (currency)",
            Self::CurrencyScalar => "Currency amount",
            Self::TextDocument => "Text document",
            Self::Custom { label, .. } => label.as_str(),
        }
    }

    pub fn is_compatible_with(&self, expected: &Self) -> bool {
        match (self, expected) {
            (Self::CurrencyList, Self::CurrencyList) => true,
            (Self::CurrencyScalar, Self::CurrencyScalar) => true,
            (Self::TextDocument, Self::TextDocument) => true,
            (Self::Custom { type_id: a, .. }, Self::Custom { type_id: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// Typed runtime/persisted value carried by a material object or produced as a result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "value_kind", rename_all = "snake_case")]
pub enum TypedValue {
    CurrencyList {
        currency: CurrencyCode,
        values_cents: Vec<i64>,
    },
    CurrencyScalar(MoneyAmount),
    TextDocument {
        title: String,
        body: String,
    },
    Custom {
        type_id: String,
        label: String,
        preview: String,
        payload: serde_json::Value,
    },
}

impl TypedValue {
    pub fn value_type(&self) -> ValueType {
        match self {
            Self::CurrencyList { .. } => ValueType::CurrencyList,
            Self::CurrencyScalar(_) => ValueType::CurrencyScalar,
            Self::TextDocument { .. } => ValueType::TextDocument,
            Self::Custom { type_id, label, .. } => ValueType::Custom {
                type_id: type_id.clone(),
                label: label.clone(),
            },
        }
    }

    /// Readable summary for cards, results, and stale-input diffs.
    pub fn summary_text(&self) -> String {
        match self {
            Self::CurrencyList {
                currency,
                values_cents,
            } => {
                let nums: Vec<String> = values_cents
                    .iter()
                    .map(|c| format_cents_plain(*c))
                    .collect();
                format!("{} ({currency})", nums.join(", "))
            }
            Self::CurrencyScalar(amount) => amount.format_human(),
            Self::TextDocument { title, body } => {
                let snippet: String = body.chars().take(48).collect();
                if snippet.is_empty() {
                    title.clone()
                } else {
                    format!("{title}: {snippet}")
                }
            }
            Self::Custom { preview, .. } => preview.clone(),
        }
    }

    /// Deterministic SHA-256 content digest used for input-basis freshness checks.
    pub fn content_digest(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        let digest = Sha256::digest(&bytes);
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        hex
    }
}

/// Explicit relationship semantics distinguishing data flow, ordering, assignment, and grouping
/// (`GWB-MM-003`, Amendment §2). Position alone never creates any of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipKind {
    /// Data flow: the target operation consumes the source's typed value/result.
    UsesResult,
    /// Scheduling dependency: the source step must finish before the target begins.
    MustFinishBefore,
    /// Resource assignment: work is assigned to an execution target/computer.
    AssignedTo,
    /// Visual/logical containment inside a group or container.
    Contains,
}

impl RelationshipKind {
    pub const fn human_label(self) -> &'static str {
        match self {
            Self::UsesResult => "Uses this result",
            Self::MustFinishBefore => "Must finish before",
            Self::AssignedTo => "Assigned to",
            Self::Contains => "Contains",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_minor_unit_currency_parsing_and_arithmetic() {
        let usd = CurrencyCode::try_new("usd").expect("normalize USD");
        assert_eq!(usd.as_str(), "USD");
        assert!(CurrencyCode::try_new("US").is_err());

        let parsed = parse_numeric_list_to_cents("120, $80, 50.00").expect("list");
        assert_eq!(parsed, vec![12_000, 8_000, 5_000]);

        assert!(parse_numeric_list_to_cents("120, nope, 50").is_err());
        assert!(parse_decimal_to_cents("12.345").is_err());

        let total = MoneyAmount::from_cents(27_000, usd.clone());
        let budget = MoneyAmount::from_whole(300, usd).expect("budget");
        let rem = budget.checked_sub(&total).expect("300 - 270");
        assert_eq!(rem.format_human(), "30 USD");

        let eur = CurrencyCode::try_new("EUR").expect("EUR");
        let eur_amt = MoneyAmount::from_whole(300, eur).expect("eur");
        assert!(eur_amt.checked_sub(&total).is_err());
    }
}
