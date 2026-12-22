//! Features provided by the adapter. Permissions and session policy are checked separately.
use crate::connection::DatabaseEngine;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupFormat {
    SqliteFile,
    PostgresDump,
    MysqlDump,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatabaseCapabilities {
    pub switch_database: bool,
    pub separate_schema: bool,
    pub routines: bool,
    pub events: bool,
    pub table_options: bool,
    pub add_constraints: bool,
    pub index_types: &'static [&'static str],
    pub truncate_table: bool,
    pub edit_properties: bool,
    pub backup: BackupFormat,
    pub isolated_writes: bool,
    pub table_export: bool,
    pub query_export: bool,
    pub table_import: bool,
}

impl DatabaseEngine {
    pub const fn capabilities(self) -> DatabaseCapabilities {
        use BackupFormat::*;
        let backup = match self {
            Self::MySql | Self::MariaDb => MysqlDump,
            Self::Postgres => PostgresDump,
            Self::Sqlite => SqliteFile,
        };
        let mysql = matches!(self, Self::MySql | Self::MariaDb);
        let sqlite = matches!(self, Self::Sqlite);
        DatabaseCapabilities {
            switch_database: mysql,
            separate_schema: matches!(self, Self::Postgres),
            routines: !sqlite,
            events: mysql,
            table_options: mysql,
            add_constraints: !sqlite,
            index_types: match self {
                Self::Sqlite => &["INDEX", "UNIQUE INDEX"],
                Self::Postgres => &["INDEX", "UNIQUE INDEX", "PRIMARY KEY"],
                Self::MySql | Self::MariaDb => &[
                    "INDEX",
                    "UNIQUE INDEX",
                    "PRIMARY KEY",
                    "FULLTEXT INDEX",
                    "SPATIAL INDEX",
                ],
            },
            truncate_table: !sqlite,
            edit_properties: mysql,
            backup,
            isolated_writes: !sqlite,
            table_export: true,
            query_export: true,
            table_import: true,
        }
    }
}
