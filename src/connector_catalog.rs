//! Product identities are separate from wire protocols and UI artwork.
//! Listing an engine does not advertise that its driver is available: the picker
//! receives readiness from the connection factory which can actually open it.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Connector {
    Postgres,
    Redshift,
    Mysql,
    MariaDb,
    SingleStore,
    SqlServer,
    Cassandra,
    ClickHouse,
    BigQuery,
    DynamoDb,
    Athena,
    InfluxDb,
    Elasticsearch,
    LibSql,
    CloudflareD1,
    MongoDb,
    Snowflake,
    Redis,
    Sqlite,
    DuckDb,
    Oracle,
    CockroachDb,
    Greenplum,
    Vertica,
    Dameng,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workspace {
    Sql,
    Documents,
    Keys,
    TimeSeries,
    WideColumn,
}
impl Workspace {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sql => "SQL editor and tables",
            Self::Documents => "Document browser and queries",
            Self::Keys => "Key browser and commands",
            Self::TimeSeries => "Time series and queries",
            Self::WideColumn => "Partition explorer",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Relational,
    Analytics,
    Documents,
    KeyValue,
    TimeSeries,
}
impl Family {
    pub const ALL: [Self; 5] = [
        Self::Relational,
        Self::Analytics,
        Self::Documents,
        Self::KeyValue,
        Self::TimeSeries,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Relational => "Relational databases",
            Self::Analytics => "Analytics and warehouses",
            Self::Documents => "Documents and search",
            Self::KeyValue => "Keys and wide columns",
            Self::TimeSeries => "Time series",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authentication {
    LocalFile,
    UsernamePassword,
    Token,
    Aws,
    Google,
    MongoUri,
    Snowflake,
}
impl Authentication {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LocalFile => "Local database file",
            Self::UsernamePassword => "Username and password",
            Self::Token => "API token",
            Self::Aws => "AWS credentials",
            Self::Google => "Google Cloud credentials",
            Self::MongoUri => "MongoDB endpoint and authentication",
            Self::Snowflake => "Snowflake account and authentication",
        }
    }
}

pub struct Metadata {
    pub name: &'static str,
    pub family: Family,
    pub workspace: Workspace,
    pub authentication: Authentication,
    pub default_port: Option<u16>,
    pub description: &'static str,
    /// Lowercase alternate names used for search; never shown as availability.
    pub aliases: &'static str,
}

impl Connector {
    /// Product verification is separate from whether a connection can be opened.
    pub const fn preview_note(self) -> Option<&'static str> {
        match self {
            Self::BigQuery
            | Self::Snowflake
            | Self::Athena
            | Self::CloudflareD1
            | Self::Redshift
            | Self::Vertica => Some("Preview · not yet verified with a live deployment."),
            Self::Dameng => Some("Preview · local connections only. Live DM8 testing is pending."),
            Self::Greenplum => Some(
                "Preview · tested with Greenplum 7.1; broader compatibility checks are ongoing.",
            ),
            _ => None,
        }
    }

    pub const ALL: [Self; 25] = [
        Self::Postgres,
        Self::Redshift,
        Self::Mysql,
        Self::MariaDb,
        Self::SingleStore,
        Self::SqlServer,
        Self::Cassandra,
        Self::ClickHouse,
        Self::BigQuery,
        Self::DynamoDb,
        Self::Athena,
        Self::InfluxDb,
        Self::Elasticsearch,
        Self::LibSql,
        Self::CloudflareD1,
        Self::MongoDb,
        Self::Snowflake,
        Self::Redis,
        Self::Sqlite,
        Self::DuckDb,
        Self::Oracle,
        Self::CockroachDb,
        Self::Greenplum,
        Self::Dameng,
        Self::Vertica,
    ];

    pub const fn metadata(self) -> Metadata {
        use Authentication as A;
        use Family as F;
        use Workspace as W;
        let (
            name,
            _initials,
            family,
            workspace,
            authentication,
            default_port,
            description,
            aliases,
        ) = match self {
            Self::Postgres => (
                "PostgreSQL",
                "Pg",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(5432),
                "Connect to a PostgreSQL server.",
                "postgres pg postgresql",
            ),
            Self::Redshift => (
                "Amazon Redshift",
                "Rs",
                F::Analytics,
                W::Sql,
                A::UsernamePassword,
                Some(5439),
                "Query an Amazon Redshift data warehouse.",
                "aws amazon redshift warehouse",
            ),
            Self::Mysql => (
                "MySQL",
                "My",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(3306),
                "Connect to a MySQL server.",
                "mysql",
            ),
            Self::MariaDb => (
                "MariaDB",
                "Ma",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(3306),
                "Connect to a MariaDB server.",
                "mariadb maria",
            ),
            Self::SingleStore => (
                "SingleStore",
                "Ss",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(3306),
                "Query a SingleStore database.",
                "singlestore memsql",
            ),
            Self::SqlServer => (
                "Microsoft SQL Server",
                "Ms",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(1433),
                "Connect to Microsoft SQL Server or Azure SQL.",
                "microsoft sql server mssql azure t-sql",
            ),
            Self::Cassandra => (
                "Cassandra",
                "Cs",
                F::KeyValue,
                W::WideColumn,
                A::UsernamePassword,
                Some(9042),
                "Explore keyspaces and read typed partitions with a CQL preview.",
                "apache cassandra cql wide column",
            ),
            Self::ClickHouse => (
                "ClickHouse",
                "Ch",
                F::Analytics,
                W::Sql,
                A::UsernamePassword,
                Some(8443),
                "Query a ClickHouse HTTP endpoint.",
                "clickhouse click house analytics",
            ),
            Self::BigQuery => (
                "BigQuery",
                "Bq",
                F::Analytics,
                W::Sql,
                A::Google,
                None,
                "Query datasets in Google Cloud BigQuery.",
                "google cloud bigquery gcp warehouse",
            ),
            Self::DynamoDb => (
                "DynamoDB",
                "Dy",
                F::KeyValue,
                W::Documents,
                A::Aws,
                None,
                "Browse DynamoDB items with explicit keys and bounded queries.",
                "amazon aws dynamodb dynamo items",
            ),
            Self::Athena => (
                "Amazon Athena",
                "At",
                F::Analytics,
                W::Sql,
                A::Aws,
                None,
                "Run SQL queries through an Athena workgroup.",
                "amazon aws athena s3",
            ),
            Self::InfluxDb => (
                "InfluxDB",
                "In",
                F::TimeSeries,
                W::TimeSeries,
                A::Token,
                Some(8086),
                "Explore measurements and query time series.",
                "influxdb influx flux time series",
            ),
            Self::Elasticsearch => (
                "Elasticsearch",
                "Es",
                F::Documents,
                W::Documents,
                A::UsernamePassword,
                Some(9200),
                "Search indices and inspect JSON documents.",
                "elastic elasticsearch search json",
            ),
            Self::LibSql => (
                "libSQL",
                "Ls",
                F::Relational,
                W::Sql,
                A::Token,
                None,
                "Connect to a remote libSQL database.",
                "libsql turso sqlite remote",
            ),
            Self::CloudflareD1 => (
                "Cloudflare D1",
                "D1",
                F::Relational,
                W::Sql,
                A::Token,
                None,
                "Query a Cloudflare D1 database through its API.",
                "cloudflare d1 sqlite workers",
            ),
            Self::MongoDb => (
                "MongoDB",
                "Mg",
                F::Documents,
                W::Documents,
                A::MongoUri,
                Some(27017),
                "Browse collections and query BSON documents.",
                "mongo mongodb atlas bson",
            ),
            Self::Snowflake => (
                "Snowflake",
                "Sf",
                F::Analytics,
                W::Sql,
                A::Snowflake,
                None,
                "Query a Snowflake warehouse with an explicit role and database.",
                "snowflake warehouse",
            ),
            Self::Redis => (
                "Redis",
                "Re",
                F::KeyValue,
                W::Keys,
                A::UsernamePassword,
                Some(6379),
                "Browse keys, inspect values and run Redis commands.",
                "redis valkey keys cache",
            ),
            Self::Sqlite => (
                "SQLite",
                "Sl",
                F::Relational,
                W::Sql,
                A::LocalFile,
                None,
                "Open a local SQLite database file.",
                "sqlite sqlite3 local file",
            ),
            Self::DuckDb => (
                "DuckDB",
                "Du",
                F::Analytics,
                W::Sql,
                A::LocalFile,
                None,
                "Open a local DuckDB database for analytical SQL.",
                "duckdb duck db parquet local file",
            ),
            Self::Dameng => (
                "Dameng DM8",
                "DM",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(5236),
                "Query a local Dameng database or connect through a local tunnel.",
                "dameng dm8 dm 达梦 达梦数据库",
            ),
            Self::Oracle => (
                "Oracle",
                "Or",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(1521),
                "Connect to an Oracle database service.",
                "oracle service sid",
            ),
            Self::CockroachDb => (
                "CockroachDB",
                "Cr",
                F::Relational,
                W::Sql,
                A::UsernamePassword,
                Some(26257),
                "Query a CockroachDB cluster.",
                "cockroach cockroachdb distributed postgres",
            ),
            Self::Greenplum => (
                "Greenplum",
                "Gp",
                F::Analytics,
                W::Sql,
                A::UsernamePassword,
                Some(5432),
                "Query a Greenplum analytical database.",
                "greenplum postgres warehouse",
            ),
            Self::Vertica => (
                "Vertica",
                "Ve",
                F::Analytics,
                W::Sql,
                A::UsernamePassword,
                Some(5433),
                "Query a Vertica analytical database.",
                "vertica warehouse",
            ),
        };
        Metadata {
            name,
            family,
            workspace,
            authentication,
            default_port,
            description,
            aliases,
        }
    }

    /// Existing artwork is reused only for the actual product, not a wire-compatible cousin.
    pub fn legacy_engine(self) -> Option<crate::icons::DatabaseEngine> {
        use crate::icons::DatabaseEngine as D;
        match self {
            Self::Postgres => Some(D::Postgres),
            Self::Mysql => Some(D::Mysql),
            Self::MariaDb => Some(D::MariaDb),
            Self::Redis => Some(D::Redis),
            Self::Sqlite => Some(D::Sqlite),
            _ => None,
        }
    }

    pub fn matches(self, normalized_search: &str) -> bool {
        normalized_search.split_whitespace().all(|word| {
            self.metadata().aliases.contains(word)
                || self.metadata().name.to_lowercase().contains(word)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_keeps_product_identity_separate_from_protocol() {
        let unique: std::collections::HashSet<_> = Connector::ALL.into_iter().collect();
        assert_eq!(unique.len(), 25);
        assert_ne!(Connector::MariaDb, Connector::SingleStore);
        assert_eq!(
            Connector::ALL
                .into_iter()
                .filter(|c| c.legacy_engine().is_some())
                .count(),
            5
        );
        assert!(Connector::Dameng.matches("达梦 dm8"));
        assert!(Connector::SqlServer.matches("azure sql"));
        assert!(Connector::LibSql.matches("turso"));
        assert!(Connector::CloudflareD1.matches("cloudflare d1"));
        assert!(!Connector::Postgres.matches("redis"));
    }
}
