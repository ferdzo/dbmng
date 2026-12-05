use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

const POSTGRESQL_SVG: &[u8] = include_bytes!("../assets/engines/postgresql.svg");
const MYSQL_SVG: &[u8] = include_bytes!("../assets/engines/mysql.svg");
const MARIADB_SVG: &[u8] = include_bytes!("../assets/engines/mariadb.svg");
const SQLITE_SVG: &[u8] = include_bytes!("../assets/engines/sqlite.svg");

/// Combined asset source bundling local database engine SVGs alongside
/// `gpui-kit`'s Lucide icon catalog (`AllAssets`).
pub struct DbmngAssets;

impl AssetSource for DbmngAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            "engines/postgresql.svg" => Ok(Some(Cow::Borrowed(POSTGRESQL_SVG))),
            "engines/mysql.svg" => Ok(Some(Cow::Borrowed(MYSQL_SVG))),
            "engines/mariadb.svg" => Ok(Some(Cow::Borrowed(MARIADB_SVG))),
            "engines/sqlite.svg" => Ok(Some(Cow::Borrowed(SQLITE_SVG))),
            _ => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path == "engines" {
            return Ok(vec![
                "engines/postgresql.svg".into(),
                "engines/mysql.svg".into(),
                "engines/mariadb.svg".into(),
                "engines/sqlite.svg".into(),
            ]);
        }
        gpui_kit::assets::AllAssets.list(path)
    }
}
