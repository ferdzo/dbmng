use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

const POSTGRESQL_PNG: &[u8] = include_bytes!("../assets/engines/postgresql.png");
const MYSQL_PNG: &[u8] = include_bytes!("../assets/engines/mysql.png");
const POSTGRESQL_SVG: &[u8] = include_bytes!("../assets/engines/postgresql.svg");
const MYSQL_SVG: &[u8] = include_bytes!("../assets/engines/mysql.svg");

/// Combined asset source bundling local database engine logos alongside
/// `gpui-kit`'s Lucide icon catalog (`AllAssets`).
pub struct DbmngAssets;

impl AssetSource for DbmngAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            "engines/postgresql.png" => Ok(Some(Cow::Borrowed(POSTGRESQL_PNG))),
            "engines/mysql.png" => Ok(Some(Cow::Borrowed(MYSQL_PNG))),
            "engines/postgresql.svg" => Ok(Some(Cow::Borrowed(POSTGRESQL_SVG))),
            "engines/mysql.svg" => Ok(Some(Cow::Borrowed(MYSQL_SVG))),
            _ => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path == "engines" {
            return Ok(vec![
                "engines/postgresql.png".into(),
                "engines/mysql.png".into(),
                "engines/postgresql.svg".into(),
                "engines/mysql.svg".into(),
            ]);
        }
        gpui_kit::assets::AllAssets.list(path)
    }
}
