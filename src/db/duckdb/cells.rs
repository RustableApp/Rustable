//! Shared bounded Arrow-to-grid representation; export retains identical value fidelity.
use super::*;
pub(super) fn decode_row(
    batch: &::duckdb::arrow::record_batch::RecordBatch,
    formatters: &[::duckdb::arrow::util::display::ArrayFormatter<'_>],
    row: usize,
) -> Result<Vec<Value>, String> {
    let mut cells = Vec::with_capacity(batch.num_columns());
    let mut row_remaining = result_store::MAX_ROW_BYTES.saturating_sub(
        std::mem::size_of::<Vec<Value>>() + batch.num_columns() * std::mem::size_of::<Value>(),
    );
    for (column, formatter) in batch.columns().iter().zip(formatters) {
        use ::duckdb::arrow::{
            array::{Array, BinaryArray, FixedSizeBinaryArray, LargeBinaryArray},
            datatypes::DataType,
        };
        if column.is_null(row) {
            cells.push(Value::Null);
            continue;
        }
        let binary = if let Some(values) = column.as_any().downcast_ref::<BinaryArray>() {
            Some(values.value(row))
        } else if let Some(values) = column.as_any().downcast_ref::<LargeBinaryArray>() {
            Some(values.value(row))
        } else {
            column
                .as_any()
                .downcast_ref::<FixedSizeBinaryArray>()
                .map(|values| values.value(row))
        };
        if let Some(bytes) = binary {
            if bytes.len() > BYTE_LIMIT || bytes.len() > row_remaining {
                return Err("A binary cell exceeds 16 MiB or its row exceeds 64 MiB.".into());
            }
            row_remaining -= bytes.len();
            cells.push(Value::Blob(bytes.to_vec()));
            continue;
        }
        let mut text = BoundedText(String::new(), row_remaining.min(BYTE_LIMIT));
        use std::fmt::Write;
        write!(&mut text, "{}", formatter.value(row))
            .map_err(|_| "A displayed cell exceeds 16 MiB or its row exceeds 64 MiB.")?;
        row_remaining = row_remaining
            .checked_sub(text.0.capacity())
            .ok_or("A displayed row exceeds 64 MiB.")?;
        let cell = match column.data_type() {
            DataType::Int8
            | DataType::Int16
            | DataType::Int32
            | DataType::Int64
            | DataType::UInt8
            | DataType::UInt16
            | DataType::UInt32
            | DataType::UInt64 => text
                .0
                .parse::<i64>()
                .map(Value::Integer)
                .unwrap_or_else(|_| Value::Text(text.0)),
            DataType::Float32 | DataType::Float64 => text
                .0
                .parse::<f64>()
                .map(Value::Real)
                .unwrap_or_else(|_| Value::Text(text.0)),
            _ => Value::Text(text.0),
        };
        cells.push(cell);
    }
    Ok(cells)
}
