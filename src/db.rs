use crate::models::{CompatInfo, EpicAccount, GameSettingsUpdate, OptimizerRun, QuarantineJob};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| format!("Error abriendo SQLite: {e}"))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS steam_names (
                appid TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                linux_native INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS compat_cache (
                cache_key TEXT PRIMARY KEY,
                protondb_tier TEXT NOT NULL,
                protondb_score REAL,
                anticheat_status TEXT NOT NULL,
                anticheat_name TEXT,
                linux_playable INTEGER NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS anticheat_db (
                norm_title TEXT PRIMARY KEY,
                raw_title TEXT NOT NULL,
                status TEXT NOT NULL,
                anticheats TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS game_settings (
                game_id TEXT PRIMARY KEY,
                mangohud INTEGER NOT NULL DEFAULT 0,
                gamemode INTEGER NOT NULL DEFAULT 1,
                custom_env TEXT
            );

            CREATE TABLE IF NOT EXISTS epic_accounts (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                config_dir TEXT NOT NULL,
                display_name TEXT,
                last_sync TEXT
            );

            CREATE TABLE IF NOT EXISTS optimizer_runs (
                id TEXT PRIMARY KEY,
                game_id TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS quarantine_jobs (
                id TEXT PRIMARY KEY,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS meta_kv (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS game_covers (
                norm_title TEXT PRIMARY KEY,
                cover_url TEXT NOT NULL,
                hero_url TEXT,
                updated_at TEXT NOT NULL
            );
            ",
        )
        .map_err(|e| format!("Error inicializando esquema SQLite: {e}"))?;

        // Safe migration if game_covers already existed without hero_url
        let _ = conn.execute("ALTER TABLE game_covers ADD COLUMN hero_url TEXT", []);

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn get_meta(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row("SELECT v FROM meta_kv WHERE k = ?1", params![key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_meta(&self, key: &str, val: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO meta_kv(k, v) VALUES(?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
                params![key, val],
            );
        }
    }

    pub fn get_cover(&self, norm_title: &str) -> Option<(String, Option<String>)> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT cover_url, hero_url FROM game_covers WHERE norm_title = ?1",
            params![norm_title],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn put_cover(&self, norm_title: &str, cover_url: &str, hero_url: Option<&str>) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO game_covers(norm_title, cover_url, hero_url, updated_at) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(norm_title) DO UPDATE SET cover_url=excluded.cover_url, hero_url=COALESCE(excluded.hero_url, game_covers.hero_url), updated_at=excluded.updated_at",
                params![norm_title, cover_url, hero_url, Utc::now().to_rfc3339()],
            );
        }
    }

    pub fn get_steam_name(&self, appid: &str) -> Option<(String, bool)> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT name, linux_native FROM steam_names WHERE appid = ?1",
            params![appid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i32>(1)? != 0)),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn put_steam_name(&self, appid: &str, name: &str, linux_native: bool) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO steam_names(appid, name, linux_native, updated_at) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(appid) DO UPDATE SET name=excluded.name, linux_native=excluded.linux_native, updated_at=excluded.updated_at",
                params![appid, name, if linux_native { 1 } else { 0 }, Utc::now().to_rfc3339()],
            );
        }
    }

    pub fn get_compat(&self, key: &str) -> Option<CompatInfo> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT protondb_tier, protondb_score, anticheat_status, anticheat_name, linux_playable, updated_at
             FROM compat_cache WHERE cache_key = ?1",
            params![key],
            |r| {
                Ok(CompatInfo {
                    protondb_tier: r.get(0)?,
                    protondb_score: r.get(1)?,
                    anticheat_status: r.get(2)?,
                    anticheat_name: r.get(3)?,
                    linux_playable: r.get::<_, i32>(4)? != 0,
                    updated_at: r.get(5)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn put_compat(&self, key: &str, info: &CompatInfo) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO compat_cache(cache_key, protondb_tier, protondb_score, anticheat_status, anticheat_name, linux_playable, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(cache_key) DO UPDATE SET
                   protondb_tier=excluded.protondb_tier,
                   protondb_score=excluded.protondb_score,
                   anticheat_status=excluded.anticheat_status,
                   anticheat_name=excluded.anticheat_name,
                   linux_playable=excluded.linux_playable,
                   updated_at=excluded.updated_at",
                params![
                    key,
                    info.protondb_tier,
                    info.protondb_score,
                    info.anticheat_status,
                    info.anticheat_name,
                    if info.linux_playable { 1 } else { 0 },
                    info.updated_at
                ],
            );
        }
    }

    pub fn bulk_replace_anticheat(&self, entries: &[(String, String, String, String)]) {
        if let Ok(mut conn) = self.conn.lock() {
            let now = Utc::now().to_rfc3339();
            if let Ok(tx) = conn.transaction() {
                let _ = tx.execute("DELETE FROM anticheat_db", []);
                {
                    if let Ok(mut stmt) = tx.prepare(
                        "INSERT OR REPLACE INTO anticheat_db(norm_title, raw_title, status, anticheats, updated_at)
                         VALUES(?1, ?2, ?3, ?4, ?5)",
                    ) {
                        for (norm, raw, status, ac) in entries {
                            let _ = stmt.execute(params![norm, raw, status, ac, now]);
                        }
                    }
                }
                let _ = tx.commit();
            }
        }
    }

    pub fn lookup_anticheat(&self, norm_title: &str) -> Option<(String, String)> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT status, anticheats FROM anticheat_db WHERE norm_title = ?1",
            params![norm_title],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn get_all_game_settings(&self) -> HashMap<String, GameSettingsUpdate> {
        let mut map = HashMap::new();
        if let Ok(conn) = self.conn.lock() {
            if let Ok(mut stmt) =
                conn.prepare("SELECT game_id, mangohud, gamemode, custom_env FROM game_settings")
            {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        GameSettingsUpdate {
                            mangohud: r.get::<_, i32>(1)? != 0,
                            gamemode: r.get::<_, i32>(2)? != 0,
                            custom_env: r.get(3)?,
                        },
                    ))
                }) {
                    for row in rows.flatten() {
                        map.insert(row.0, row.1);
                    }
                }
            }
        }
        map
    }

    pub fn save_game_settings(&self, game_id: &str, cfg: &GameSettingsUpdate) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO game_settings(game_id, mangohud, gamemode, custom_env) VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(game_id) DO UPDATE SET mangohud=excluded.mangohud, gamemode=excluded.gamemode, custom_env=excluded.custom_env",
                params![
                    game_id,
                    if cfg.mangohud { 1 } else { 0 },
                    if cfg.gamemode { 1 } else { 0 },
                    cfg.custom_env
                ],
            );
        }
    }

    pub fn list_epic_accounts(&self) -> Vec<EpicAccount> {
        let mut out = Vec::new();
        if let Ok(conn) = self.conn.lock() {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, label, config_dir, display_name, last_sync FROM epic_accounts ORDER BY label ASC",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    let config_dir: String = r.get(2)?;
                    let auth_exists = Path::new(&config_dir).join("user.json").exists();
                    Ok(EpicAccount {
                        id: r.get(0)?,
                        label: r.get(1)?,
                        config_dir,
                        display_name: r.get(3)?,
                        game_count: 0,
                        authenticated: auth_exists,
                        last_sync: r.get(4)?,
                    })
                }) {
                    for acc in rows.flatten() {
                        out.push(acc);
                    }
                }
            }
        }
        out
    }

    pub fn upsert_epic_account(&self, acc: &EpicAccount) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO epic_accounts(id, label, config_dir, display_name, last_sync) VALUES(?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET label=excluded.label, config_dir=excluded.config_dir, display_name=excluded.display_name, last_sync=excluded.last_sync",
                params![acc.id, acc.label, acc.config_dir, acc.display_name, acc.last_sync],
            );
        }
    }

    pub fn delete_epic_account(&self, id: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute("DELETE FROM epic_accounts WHERE id = ?1", params![id]);
        }
    }

    pub fn save_optimizer_run(&self, run: &OptimizerRun) {
        if let Ok(json) = serde_json::to_string(run) {
            if let Ok(conn) = self.conn.lock() {
                let _ = conn.execute(
                    "INSERT INTO optimizer_runs(id, game_id, payload_json, created_at) VALUES(?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET payload_json=excluded.payload_json",
                    params![run.id, run.game_id, json, run.created_at],
                );
            }
        }
    }

    pub fn list_optimizer_runs(&self) -> Vec<OptimizerRun> {
        let mut out = Vec::new();
        if let Ok(conn) = self.conn.lock() {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT payload_json FROM optimizer_runs ORDER BY created_at DESC LIMIT 30",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    for s in rows.flatten() {
                        if let Ok(run) = serde_json::from_str::<OptimizerRun>(&s) {
                            out.push(run);
                        }
                    }
                }
            }
        }
        out
    }

    pub fn get_optimizer_run(&self, id: &str) -> Option<OptimizerRun> {
        let conn = self.conn.lock().ok()?;
        let s: String = conn
            .query_row(
                "SELECT payload_json FROM optimizer_runs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()?;
        serde_json::from_str(&s).ok()
    }

    pub fn save_quarantine_job(&self, job: &QuarantineJob) {
        if let Ok(json) = serde_json::to_string(job) {
            if let Ok(conn) = self.conn.lock() {
                let _ = conn.execute(
                    "INSERT INTO quarantine_jobs(id, payload_json, created_at) VALUES(?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET payload_json=excluded.payload_json",
                    params![job.id, json, job.created_at],
                );
            }
        }
    }

    pub fn list_quarantine_jobs(&self) -> Vec<QuarantineJob> {
        let mut out = Vec::new();
        if let Ok(conn) = self.conn.lock() {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT payload_json FROM quarantine_jobs ORDER BY created_at DESC LIMIT 40",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    for s in rows.flatten() {
                        if let Ok(j) = serde_json::from_str::<QuarantineJob>(&s) {
                            out.push(j);
                        }
                    }
                }
            }
        }
        out
    }
}
