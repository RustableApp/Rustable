use super::*;
use tiberius::ColumnData;
pub(super) fn row(row: tiberius::Row) -> Result<Vec<Value>, String> {
    row.cells()
        .enumerate()
        .map(|(i, (_, value))| {
            Ok(match value {
                ColumnData::U8(Some(v)) => Value::Integer(i64::from(*v)),
                ColumnData::I16(Some(v)) => Value::Integer(i64::from(*v)),
                ColumnData::I32(Some(v)) => Value::Integer(i64::from(*v)),
                ColumnData::I64(Some(v)) => Value::Integer(*v),
                ColumnData::F32(Some(v)) => Value::Real(f64::from(*v)),
                ColumnData::F64(Some(v)) => Value::Real(*v),
                ColumnData::Bit(Some(v)) => Value::Integer(i64::from(*v)),
                ColumnData::String(Some(v)) => Value::Text(v.to_string()),
                ColumnData::Binary(Some(v)) => Value::Blob(v.to_vec()),
                ColumnData::Guid(Some(v)) => Value::Text(v.to_string()),
                ColumnData::Numeric(Some(v)) => Value::Text(v.to_string()),
                ColumnData::Xml(Some(v)) => Value::Text(v.to_string()),
                ColumnData::DateTime(Some(_))
                | ColumnData::SmallDateTime(Some(_))
                | ColumnData::DateTime2(Some(_)) => Value::Text(
                    row.try_get::<chrono::NaiveDateTime, _>(i)
                        .map_err(|e| e.to_string())?
                        .map(|v| v.to_string())
                        .ok_or("Invalid datetime value")?,
                ),
                ColumnData::Date(Some(_)) => Value::Text(
                    row.try_get::<chrono::NaiveDate, _>(i)
                        .map_err(|e| e.to_string())?
                        .map(|v| v.to_string())
                        .ok_or("Invalid date value")?,
                ),
                ColumnData::Time(Some(_)) => Value::Text(
                    row.try_get::<chrono::NaiveTime, _>(i)
                        .map_err(|e| e.to_string())?
                        .map(|v| v.to_string())
                        .ok_or("Invalid time value")?,
                ),
                ColumnData::DateTimeOffset(Some(_)) => Value::Text(
                    row.try_get::<chrono::DateTime<chrono::FixedOffset>, _>(i)
                        .map_err(|e| e.to_string())?
                        .map(|v| v.to_rfc3339())
                        .ok_or("Invalid datetime offset value")?,
                ),
                _ => Value::Null,
            })
        })
        .collect()
}
