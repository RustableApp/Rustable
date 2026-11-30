//! Bounded owned key metadata. Composite key values remain unsupported.
use super::{
    ColumnType, Error, NativeType, Result, charge_catalog_bytes, validate_catalog_identifier,
};
use std::collections::BTreeMap;
#[derive(Default)]
pub(super) struct Table {
    pub columns: usize,
    pub partition: BTreeMap<i32, Key>,
    pub clustering: BTreeMap<i32, String>,
}
pub(super) struct Key {
    pub name: String,
    pub native: Option<NativeType>,
}
impl Key {
    pub fn column_type(&self) -> Option<ColumnType<'static>> {
        self.native.clone().map(ColumnType::Native)
    }
}
#[derive(Default)]
pub(super) struct Builder {
    pub tables: BTreeMap<String, Table>,
    bytes: usize,
    rows: usize,
}
impl Builder {
    pub fn accept(
        &mut self,
        (table, name, kind, position, typ): (String, String, String, i32, String),
    ) -> Result<()> {
        self.rows += 1;
        if self.rows > 128_000 {
            return Err(Error::message(
                "Cassandra catalog exceeds the 128,000 column limit",
            ));
        }
        validate_catalog_identifier(&table)?;
        validate_catalog_identifier(&name)?;
        if typ.len() > 4096 || kind.len() > 32 {
            return Err(Error::message(
                "Cassandra column metadata exceeds the display limit",
            ));
        }
        if !self.tables.contains_key(&table) && self.tables.len() >= 1000 {
            return Err(Error::message(
                "Cassandra catalog exceeds the 1,000 table limit; choose a smaller keyspace",
            ));
        }
        charge_catalog_bytes(
            &mut self.bytes,
            table.len() + name.len() + typ.len() + kind.len() + 256,
        )?;
        let table = self.tables.entry(table).or_default();
        table.columns += 1;
        match kind.as_str() {
            "partition_key" => {
                if !(0..128).contains(&position)
                    || table
                        .partition
                        .insert(
                            position,
                            Key {
                                name,
                                native: native_type(&typ),
                            },
                        )
                        .is_some()
                {
                    return Err(Error::message(
                        "Cassandra returned invalid partition-key positions",
                    ));
                }
            }
            "clustering" => {
                if !(0..128).contains(&position)
                    || table.clustering.insert(position, name).is_some()
                {
                    return Err(Error::message(
                        "Cassandra returned invalid clustering-key positions",
                    ));
                }
            }
            "regular" | "static" => (),
            _ => return Err(Error::message("Cassandra returned an unknown column kind")),
        }
        Ok(())
    }
    pub fn finish(self) -> Result<BTreeMap<String, Table>> {
        for table in self.tables.values() {
            if table.partition.is_empty()
                || table
                    .partition
                    .keys()
                    .copied()
                    .ne(0..table.partition.len() as i32)
                || table
                    .clustering
                    .keys()
                    .copied()
                    .ne(0..table.clustering.len() as i32)
            {
                return Err(Error::message(
                    "Cassandra returned incomplete key metadata; refresh the catalog",
                ));
            }
        }
        Ok(self.tables)
    }
}
pub(super) fn native_type(value: &str) -> Option<NativeType> {
    Some(match value {
        "ascii" => NativeType::Ascii,
        "bigint" => NativeType::BigInt,
        "blob" => NativeType::Blob,
        "boolean" => NativeType::Boolean,
        "counter" => NativeType::Counter,
        "date" => NativeType::Date,
        "decimal" => NativeType::Decimal,
        "double" => NativeType::Double,
        "duration" => NativeType::Duration,
        "float" => NativeType::Float,
        "inet" => NativeType::Inet,
        "int" => NativeType::Int,
        "smallint" => NativeType::SmallInt,
        "text" | "varchar" => NativeType::Text,
        "time" => NativeType::Time,
        "timestamp" => NativeType::Timestamp,
        "timeuuid" => NativeType::Timeuuid,
        "tinyint" => NativeType::TinyInt,
        "uuid" => NativeType::Uuid,
        "varint" => NativeType::Varint,
        _ => return None,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn row(name: &str, position: i32, typ: &str) -> (String, String, String, i32, String) {
        (
            "events".into(),
            name.into(),
            "partition_key".into(),
            position,
            typ.into(),
        )
    }
    #[test]
    fn typed_keys_follow_server_positions_and_composites_are_never_string_bound() {
        let mut builder = Builder::default();
        builder.accept(row("day", 1, "int")).unwrap();
        builder.accept(row("tenant", 0, "text")).unwrap();
        let tables = builder.finish().unwrap();
        let keys = &tables["events"].partition;
        assert_eq!(keys[&0].name, "tenant");
        assert_eq!(keys[&1].native, Some(NativeType::Int));
        assert_eq!(native_type("frozen<some_udt>"), None);
        assert_eq!(native_type("'int'"), None);
        assert_eq!(native_type("some_udt"), None);
    }
    #[test]
    fn missing_duplicate_and_oversized_metadata_are_rejected() {
        let mut builder = Builder::default();
        builder.accept(row("day", 1, "int")).unwrap();
        assert!(builder.finish().is_err());
        let mut builder = Builder::default();
        builder.accept(row("tenant", 0, "text")).unwrap();
        assert!(builder.accept(row("day", 0, "int")).is_err());
        assert!(
            Builder::default()
                .accept(row("tenant", 0, &"x".repeat(4097)))
                .is_err()
        );
        let mut builder = Builder {
            bytes: 16 * 1024 * 1024,
            ..Default::default()
        };
        assert!(builder.accept(row("tenant", 0, "text")).is_err());
    }
}
