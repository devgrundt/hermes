use crate::db::Database;
use crate::models::CompatInfo;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use std::sync::Arc;

pub fn normalize_title(raw: &str) -> String {
    raw.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

#[derive(Debug, Deserialize)]
struct AwacyGame {
    name: String,
    status: String,
    #[serde(default)]
    anticheats: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ProtonDbSummary {
    tier: Option<String>,
    #[serde(rename = "trendingTier")]
    trending_tier: Option<String>,
    score: Option<f64>,
}

pub async fn ensure_anticheat_db(db: Arc<Database>, force: bool) -> Result<usize, String> {
    if !force {
        if let Some(last) = db.get_meta("awacy_updated_at") {
            if let Ok(dt) = DateTime::parse_from_rfc3339(&last) {
                if Utc::now().signed_duration_since(dt.with_timezone(&Utc)) < Duration::days(7) {
                    return Ok(0);
                }
            }
        }
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("Hermes-Launcher/1.0")
        .build()
        .map_err(|e| e.to_string())?;

    let url = "https://raw.githubusercontent.com/AreWeAntiCheatYet/AreWeAntiCheatYet/master/games.json";
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("AreWeAntiCheatYet HTTP {}", resp.status()));
    }
    let games: Vec<AwacyGame> = resp.json().await.map_err(|e| e.to_string())?;

    let rows: Vec<(String, String, String, String)> = games
        .into_iter()
        .map(|g| {
            let norm = normalize_title(&g.name);
            let status = g.status.to_lowercase();
            let ac = g.anticheats.join(", ");
            (norm, g.name, status, ac)
        })
        .collect();

    let count = rows.len();
    db.bulk_replace_anticheat(&rows);
    db.set_meta("awacy_updated_at", &Utc::now().to_rfc3339());
    Ok(count)
}

pub fn evaluate_local_compat(
    db: &Database,
    platform: &str,
    store_id: &str,
    title: &str,
    is_linux_native: bool,
) -> CompatInfo {
    let cache_key = format!("{}:{}", platform, store_id);
    if let Some(cached) = db.get_compat(&cache_key) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(&cached.updated_at) {
            if Utc::now().signed_duration_since(dt.with_timezone(&Utc)) < Duration::days(7) {
                return cached;
            }
        }
    }

    let norm = normalize_title(title);
    let (ac_status, ac_name) = match db.lookup_anticheat(&norm) {
        Some((st, names)) => (st, if names.is_empty() { None } else { Some(names) }),
        None => ("none".to_string(), None),
    };

    let blocked_by_ac = matches!(ac_status.as_str(), "broken" | "denied");
    let tier = if platform == "sandbox" {
        "gold".to_string()
    } else if is_linux_native {
        "native".to_string()
    } else if blocked_by_ac {
        "borked".to_string()
    } else {
        "unknown".to_string()
    };

    CompatInfo {
        protondb_tier: tier.clone(),
        protondb_score: None,
        anticheat_status: ac_status,
        anticheat_name: ac_name,
        linux_playable: !blocked_by_ac && tier != "borked",
        updated_at: Utc::now().to_rfc3339(),
    }
}

pub async fn refresh_protondb_for_steam(
    db: Arc<Database>,
    appids: Vec<(String, String, bool)>, // (appid, title, linux_native)
) -> usize {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent("Hermes-Launcher/1.0")
        .build()
    {
        Ok(c) => c,
        Err(_) => return 0,
    };

    let mut updated = 0usize;
    for (appid, title, linux_native) in appids {
        let cache_key = format!("steam:{}", appid);
        if let Some(existing) = db.get_compat(&cache_key) {
            if existing.protondb_tier != "unknown" {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&existing.updated_at) {
                    if Utc::now().signed_duration_since(dt.with_timezone(&Utc)) < Duration::days(7) {
                        continue;
                    }
                }
            }
        }

        let norm = normalize_title(&title);
        let (ac_status, ac_name) = match db.lookup_anticheat(&norm) {
            Some((st, names)) => (st, if names.is_empty() { None } else { Some(names) }),
            None => ("none".to_string(), None),
        };
        let blocked_by_ac = matches!(ac_status.as_str(), "broken" | "denied");

        let mut tier = if linux_native {
            "native".to_string()
        } else {
            "unknown".to_string()
        };
        let mut score = None;

        if !linux_native {
            let url = format!(
                "https://www.protondb.com/api/v1/reports/summaries/{}.json",
                appid
            );
            if let Ok(resp) = client.get(&url).send().await {
                if resp.status().is_success() {
                    if let Ok(summary) = resp.json::<ProtonDbSummary>().await {
                        if let Some(t) = summary.trending_tier.or(summary.tier) {
                            let clean = t.to_lowercase();
                            if !clean.is_empty() && clean != "pending" {
                                tier = clean;
                            }
                        }
                        score = summary.score;
                    }
                }
            }
        }

        let linux_playable = !blocked_by_ac && tier != "borked";
        let info = CompatInfo {
            protondb_tier: if blocked_by_ac {
                "borked".to_string()
            } else {
                tier
            },
            protondb_score: score,
            anticheat_status: ac_status,
            anticheat_name: ac_name,
            linux_playable,
            updated_at: Utc::now().to_rfc3339(),
        };
        db.put_compat(&cache_key, &info);
        updated += 1;
    }

    updated
}
