//! Local, typed Query expressions. Values remain strings in DynamoDB JSON.
use crate::dynamodb_backend::Key;
use base64::Engine as _;
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Operator {
    #[default]
    Any,
    Equal,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Between,
    BeginsWith,
}
impl Operator {
    pub const ALL: [Self; 8] = [
        Self::Any,
        Self::Equal,
        Self::Less,
        Self::LessEqual,
        Self::Greater,
        Self::GreaterEqual,
        Self::Between,
        Self::BeginsWith,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any sort value",
            Self::Equal => "=",
            Self::Less => "<",
            Self::LessEqual => "≤",
            Self::Greater => ">",
            Self::GreaterEqual => "≥",
            Self::Between => "Between",
            Self::BeginsWith => "Begins with",
        }
    }
}
#[derive(Default)]
pub(super) struct Sort {
    pub operator: Operator,
    pub value: String,
    pub end: String,
}
pub(crate) fn attribute(key: &Key, value: &str) -> Result<Value, String> {
    if value.is_empty() {
        return Err(format!("Enter a value for {}", key.name));
    }
    let limit = if key.partition { 2048 } else { 1024 };
    match key.data_type.as_str() {
        "S" => {
            if value.len() > limit {
                return Err(format!("{} exceeds {limit} UTF-8 bytes", key.name));
            }
        }
        "N" => {
            static NUMBER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
            let number = NUMBER.get_or_init(|| {
                regex::Regex::new(r"^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$")
                    .unwrap()
            });
            if !number.is_match(value) {
                return Err(format!(
                    "{} needs a decimal number, optionally with an exponent",
                    key.name
                ));
            }
            // Exact string arithmetic: no f64 conversion or rounding of keys.
            let unsigned = value.trim_start_matches(['+', '-']);
            let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
            let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
            if let Some(first) = digits.iter().position(|digit| *digit != b'0') {
                let last = digits.iter().rposition(|digit| *digit != b'0').unwrap();
                let integer_digits = mantissa.find('.').unwrap_or(mantissa.len());
                let magnitude = exponent.parse::<i64>().ok().and_then(|exponent| {
                    exponent.checked_add(integer_digits as i64 - first as i64 - 1)
                });
                if last - first + 1 > 38
                    || magnitude.is_none_or(|value| !(-130..=125).contains(&value))
                {
                    return Err(format!(
                        "{} needs at most 38 significant digits within DynamoDB's number range",
                        key.name
                    ));
                }
            }
        }
        "B" => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(|_| format!("{} needs canonical standard base64", key.name))?;
            if bytes.is_empty() || bytes.len() > limit {
                return Err(format!("{} needs 1–{limit} decoded bytes", key.name));
            }
        }
        _ => return Err(format!("Unsupported key type for {}", key.name)),
    }
    Ok(json!({ key.data_type.clone(): value }))
}
pub(super) fn build(keys: &[Key], partition: &str, sort: &Sort) -> Result<String, String> {
    let key = keys
        .iter()
        .find(|key| key.partition)
        .ok_or("Choose a table or index with a partition key")?;
    let mut names = serde_json::Map::new();
    names.insert("#pk".into(), json!(key.name));
    let mut values = serde_json::Map::new();
    values.insert(":pk".into(), attribute(key, partition)?);
    let mut expression = "#pk = :pk".to_owned();
    if sort.operator != Operator::Any {
        let key = keys
            .iter()
            .find(|key| !key.partition)
            .ok_or("This table or index has no sort key; choose Any sort value")?;
        if sort.operator == Operator::BeginsWith && key.data_type == "N" {
            return Err(
                "Begins with is available for String and Binary sort keys, not Number".into(),
            );
        }
        names.insert("#sk".into(), json!(key.name));
        values.insert(":sk".into(), attribute(key, &sort.value)?);
        expression.push_str(" AND ");
        expression.push_str(match sort.operator {
            Operator::Equal => "#sk = :sk",
            Operator::Less => "#sk < :sk",
            Operator::LessEqual => "#sk <= :sk",
            Operator::Greater => "#sk > :sk",
            Operator::GreaterEqual => "#sk >= :sk",
            Operator::Between => {
                values.insert(":end".into(), attribute(key, &sort.end)?);
                "#sk BETWEEN :sk AND :end"
            }
            Operator::BeginsWith => "begins_with(#sk, :sk)",
            Operator::Any => unreachable!(),
        });
    }
    serde_json::to_string_pretty(&json!({"KeyConditionExpression": expression, "ExpressionAttributeNames": names, "ExpressionAttributeValues": values})).map_err(|_| "Could not render Query expression".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_sort_conditions_escape_names_and_keep_exact_numbers() {
        let keys = [
            Key {
                name: "select # tenant".into(),
                data_type: "S".into(),
                partition: true,
            },
            Key {
                name: "order".into(),
                data_type: "N".into(),
                partition: false,
            },
        ];
        for operator in Operator::ALL {
            let sort = Sort {
                operator,
                value: "12345678901234567890123456789012345678".into(),
                end: "9.999e37".into(),
            };
            let result = build(&keys, "literal ' :pk", &sort);
            if operator == Operator::BeginsWith {
                assert!(result.is_err());
                continue;
            }
            let value: Value = serde_json::from_str(&result.unwrap()).unwrap();
            assert_eq!(value["ExpressionAttributeNames"]["#pk"], "select # tenant");
            assert_eq!(
                value["ExpressionAttributeValues"][":pk"]["S"],
                "literal ' :pk"
            );
            if operator != Operator::Any {
                assert_eq!(value["ExpressionAttributeValues"][":sk"]["N"], sort.value);
            }
        }
        assert!(attribute(&keys[1], "NaN").is_err());
        assert!(attribute(&keys[1], "1,000").is_err());
        let binary = Key {
            name: "bytes".into(),
            data_type: "B".into(),
            partition: true,
        };
        assert_eq!(attribute(&binary, "AP8=").unwrap()["B"], "AP8=");
        assert!(attribute(&binary, "not base64!").is_err());
        assert!(attribute(&binary, "AB==").is_err());
        for valid in [
            "1e-130",
            "1e125",
            "-1e-130",
            "9.9999999999999999999999999999999999999e125",
            "0001.0000000000000000000000000000000000000000",
            "-0",
            "0e999999999999999999999999",
        ] {
            assert!(attribute(&keys[1], valid).is_ok(), "{valid}");
        }
        for invalid in [
            "1e-131",
            "1e126",
            "-1e126",
            "1e99999999999999999999",
            "123456789012345678901234567890123456789",
        ] {
            assert!(attribute(&keys[1], invalid).is_err(), "{invalid}");
        }
        assert!(attribute(&keys[0], &"é".repeat(1025)).is_err());
    }
}
