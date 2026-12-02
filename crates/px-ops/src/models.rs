//! Katalog model picker — HANYA provider yang benar-benar diaktifkan.
//!
//! Sumbernya bukan `GET /v1/models` (itu registry mentah: 400+ model, sebagian
//! besar tidak dipakai), melainkan kombinasi yang sama dengan `/9r`:
//!
//! 1. `/api/providers` — hanya koneksi `isActive == true`
//! 2. `/api/models/custom` — model yang ditambahkan lewat dashboard (dikurasi)
//! 3. `/api/models` — registry provider native
//! 4. `/api/models/disabled` — model yang dimatikan di dashboard
//!
//! Aturan: node `openai-compatible-chat-*` **strict** (hanya model custom);
//! provider native memakai registry. Provider tanpa auth dianggap aktif.

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::sys::router_get;

pub const COMPATIBLE_PREFIX: &str = "openai-compatible-chat-";

/// Provider LLM tanpa auth: aktif secara intrinsik, tanpa baris koneksi.
const NO_AUTH_PROVIDERS: &[(&str, &str)] = &[("mimo-free", "mmf"), ("opencode", "oc")];

/// id provider native -> prefix rute yang dipakai katalog 9Router.
fn native_alias(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "antigravity" => "ag",
        "blackbox" => "bb",
        "codex" => "cx",
        "deepseek" => "ds",
        "gemini-cli" => "gc",
        "grok-cli" => "gcli",
        "mimo-free" => "mmf",
        "opencode" => "oc",
        _ => return None,
    })
}

/// Nama tampilan provider native (operator mengenal nama, bukan prefix).
fn native_label(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "blackbox" => "Blackbox",
        "deepseek" => "DeepSeek",
        "grok-cli" => "Grok CLI",
        "mimo-free" => "MiMo Code Free",
        "nvidia" => "NVIDIA NIM",
        "opencode" => "OpenCode Free",
        _ => return None,
    })
}

#[derive(Debug, Clone)]
pub struct ModelGroup {
    pub id: String,
    pub name: String,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelCatalog {
    pub groups: Vec<ModelGroup>,
    /// Semua model enabled, urut nama — dipakai untuk pesan error/ringkas.
    pub total: usize,
    pub source: &'static str,
    pub error: Option<String>,
}

impl ModelCatalog {
    pub fn all_models(&self) -> Vec<String> {
        let mut v: Vec<String> = self.groups.iter().flat_map(|g| g.models.clone()).collect();
        v.sort();
        v.dedup();
        v
    }

    pub fn group(&self, index: usize) -> Option<&ModelGroup> {
        self.groups.get(index)
    }

    pub fn provider_summary(&self) -> String {
        self.groups
            .iter()
            .map(|g| format!("{} · {}", g.name, g.models.len()))
            .collect::<Vec<_>>()
            .join("  |  ")
    }
}

fn as_array(value: Option<&Value>, key: &str) -> Vec<Value> {
    match value.and_then(|v| v.get(key)).and_then(Value::as_array) {
        Some(arr) => arr.clone(),
        None => Vec::new(),
    }
}

fn prefix_of(model_id: &str) -> &str {
    model_id.split_once('/').map(|(p, _)| p).unwrap_or("")
}

fn humanize(id: &str) -> String {
    if let Some(label) = native_label(id) {
        return label.to_string();
    }
    // Prefix rute (gcli/oc) tetap tampil sebagai nama aslinya.
    if let Some((provider, _)) = native_alias_table()
        .iter()
        .find(|(_, alias)| *alias == id)
    {
        if let Some(label) = native_label(provider) {
            return label.to_string();
        }
    }
    id.split(|c| c == '-' || c == '_' || c == ' ')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn native_alias_table() -> &'static [(&'static str, &'static str)] {
    &[
        ("antigravity", "ag"),
        ("blackbox", "bb"),
        ("codex", "cx"),
        ("deepseek", "ds"),
        ("gemini-cli", "gc"),
        ("grok-cli", "gcli"),
        ("mimo-free", "mmf"),
        ("opencode", "oc"),
    ]
}

struct GroupAcc {
    provider_ids: Vec<String>,
    compatible: bool,
    name: String,
}

/// Bangun katalog: hanya provider aktif, model terkurasi, tanpa yang disabled.
pub fn collect_enabled_models(
    base_url: &str,
    api_key: &str,
    data_dir: Option<&Path>,
) -> ModelCatalog {
    collect_with(|endpoint| router_get(base_url, api_key, data_dir, endpoint, 10))
}

/// Inti logika, menerima fetcher supaya bisa diuji tanpa jaringan.
pub fn collect_with<F>(get: F) -> ModelCatalog
where
    F: Fn(&str) -> Result<Value, String>,
{

    let providers = match get("/api/providers") {
        Ok(v) => v,
        Err(e) => {
            return ModelCatalog {
                groups: Vec::new(),
                total: 0,
                source: "9router",
                error: Some(format!("providers: {e}")),
            }
        }
    };
    let custom = get("/api/models/custom").unwrap_or(Value::Null);
    let disabled = get("/api/models/disabled").unwrap_or(Value::Null);
    let native_rows = get("/api/models").unwrap_or(Value::Null);

    // ── koneksi aktif → grup per alias ─────────────────────────────────────
    let mut groups: BTreeMap<String, GroupAcc> = BTreeMap::new();
    for conn in as_array(Some(&providers), "connections") {
        if conn.get("isActive").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let provider_id = conn.get("provider").and_then(Value::as_str).unwrap_or("");
        if provider_id.is_empty() {
            continue;
        }
        let details = conn.get("providerSpecificData");
        let prefix = details
            .and_then(|d| d.get("prefix"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let node_name = details
            .and_then(|d| d.get("nodeName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let alias = if !prefix.is_empty() {
            prefix.to_string()
        } else if let Some(a) = native_alias(provider_id) {
            a.to_string()
        } else {
            provider_id.to_string()
        };
        let compatible = provider_id.starts_with(COMPATIBLE_PREFIX);
        let entry = groups.entry(alias.clone()).or_insert_with(|| GroupAcc {
            provider_ids: Vec::new(),
            compatible,
            name: String::new(),
        });
        if entry.name.is_empty() {
            entry.name = if !node_name.is_empty() {
                node_name.to_string()
            } else {
                humanize(provider_id)
            };
        }
        if !entry.provider_ids.iter().any(|p| p == provider_id) {
            entry.provider_ids.push(provider_id.to_string());
        }
        if !compatible {
            entry.compatible = false;
        }
    }

    for (provider, alias) in NO_AUTH_PROVIDERS {
        let entry = groups.entry((*alias).to_string()).or_insert_with(|| GroupAcc {
            provider_ids: Vec::new(),
            compatible: false,
            name: humanize(provider),
        });
        if !entry.provider_ids.iter().any(|p| p == provider) {
            entry.provider_ids.push((*provider).to_string());
        }
    }

    // ── model tambahan dashboard (kunci = id provider panjang) ─────────────
    let mut added: HashMap<String, Vec<String>> = HashMap::new();
    for model in as_array(Some(&custom), "models") {
        let kind = model.get("type").and_then(Value::as_str).unwrap_or("llm");
        if kind != "llm" {
            continue;
        }
        let alias = model.get("providerAlias").and_then(Value::as_str).unwrap_or("");
        let id = model.get("id").and_then(Value::as_str).unwrap_or("");
        if alias.is_empty() || id.is_empty() {
            continue;
        }
        added.entry(alias.to_string()).or_default().push(id.to_string());
    }

    // ── registry native ────────────────────────────────────────────────────
    let mut enabled_ids: Vec<String> = Vec::new();
    for (alias, acc) in &groups {
        if acc.compatible {
            continue;
        }
        enabled_ids.push(alias.clone());
        enabled_ids.extend(acc.provider_ids.iter().cloned());
    }
    let mut native_by_provider: HashMap<String, Vec<String>> = HashMap::new();
    for row in as_array(Some(&native_rows), "models") {
        let provider = row.get("provider").and_then(Value::as_str).unwrap_or("");
        let routed = row.get("routedModel").and_then(Value::as_str).unwrap_or("");
        if provider.is_empty() || routed.is_empty() {
            continue;
        }
        let alias = prefix_of(routed);
        let hit = enabled_ids.iter().any(|e| e == provider) || (!alias.is_empty() && enabled_ids.iter().any(|e| e == alias));
        if !hit {
            continue;
        }
        native_by_provider
            .entry(provider.to_string())
            .or_default()
            .push(routed.to_string());
    }

    // ── disabled ───────────────────────────────────────────────────────────
    let mut disabled_map: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(map) = disabled.get("disabled").and_then(Value::as_object) {
        for (k, v) in map {
            let list = v
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            disabled_map.insert(k.clone(), list);
        }
    }
    let is_disabled = |full_id: &str, alias: &str, provider_ids: &[String]| -> bool {
        let local = full_id.strip_prefix(&format!("{alias}/")).unwrap_or(full_id);
        let mut keys: Vec<&str> = vec![alias];
        keys.extend(provider_ids.iter().map(String::as_str));
        keys.iter().any(|k| {
            disabled_map
                .get(*k)
                .map(|list| list.iter().any(|d| d == local))
                .unwrap_or(false)
        })
    };

    // ── rakit grup ─────────────────────────────────────────────────────────
    let mut out: Vec<ModelGroup> = Vec::new();
    for (alias, acc) in groups {
        let mut collected: Vec<String> = Vec::new();
        if !acc.compatible {
            for provider_id in &acc.provider_ids {
                if let Some(list) = native_by_provider.get(provider_id) {
                    collected.extend(list.iter().cloned());
                }
            }
        }
        let mut keys = vec![alias.clone()];
        keys.extend(acc.provider_ids.iter().cloned());
        for key in &keys {
            if let Some(list) = added.get(key) {
                for raw in list {
                    let full = if raw.starts_with(&format!("{alias}/")) {
                        raw.clone()
                    } else {
                        format!("{alias}/{raw}")
                    };
                    collected.push(full);
                }
            }
        }
        let mut seen: Vec<String> = Vec::new();
        for full in collected {
            if seen.iter().any(|s| s == &full) {
                continue;
            }
            if is_disabled(&full, &alias, &acc.provider_ids) {
                continue;
            }
            seen.push(full);
        }
        if seen.is_empty() {
            continue;
        }
        seen.sort();
        out.push(ModelGroup {
            id: alias,
            name: acc.name,
            models: seen,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));

    let total = out.iter().map(|g| g.models.len()).sum();
    ModelCatalog {
        groups: out,
        total,
        source: "9router-enabled",
        error: None,
    }
}

/// Label tombol provider: `<nama> · <jumlah model>`.
pub fn provider_button(model: &ModelGroup) -> String {
    format!("{} · {}", model.name, model.models.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, name: &str, models: &[&str]) -> ModelGroup {
        ModelGroup {
            id: id.into(),
            name: name.into(),
            models: models.iter().map(|m| m.to_string()).collect(),
        }
    }

    #[test]
    fn provider_button_memakai_nama_bukan_prefix() {
        let g = group("ih", "Inferhub", &["ih/a", "ih/b", "ih/c"]);
        assert_eq!(provider_button(&g), "Inferhub · 3");
    }

    #[test]
    fn humanize_memakai_label_bawaan_provider_native() {
        assert_eq!(humanize("gcli"), "Grok CLI");
        assert_eq!(humanize("oc"), "OpenCode Free");
        assert_eq!(humanize("grok-cli"), "Grok CLI");
    }

    #[test]
    fn humanize_merapikan_id_tak_dikenal() {
        assert_eq!(humanize("some-provider"), "Some Provider");
        assert_eq!(humanize("xj9"), "Xj9");
    }

    #[test]
    fn total_dan_all_models_terhitung_benar() {
        let catalog = ModelCatalog {
            groups: vec![
                group("gcli", "Grok CLI", &["gcli/b", "gcli/a"]),
                group("ih", "Inferhub", &["ih/c"]),
            ],
            total: 3,
            source: "9router-enabled",
            error: None,
        };
        assert_eq!(catalog.total, 3);
        assert_eq!(catalog.all_models(), vec!["gcli/a", "gcli/b", "ih/c"]);
        assert_eq!(catalog.provider_summary(), "Grok CLI · 2  |  Inferhub · 1");
    }
    /// Fixture bentuk payload 9Router asli (dipotong ke kasus penting).
    fn fixture(endpoint: &str) -> Result<Value, String> {
        Ok(match endpoint {
            "/api/providers" => serde_json::json!({
                "connections": [
                    // node compatible aktif, nama dari nodeName
                    {"provider": "openai-compatible-chat-ih", "isActive": true,
                     "providerSpecificData": {"prefix": "ih", "nodeName": "Inferhub"}},
                    // node compatible MATI -> modelnya harus hilang
                    {"provider": "openai-compatible-chat-dead", "isActive": false,
                     "providerSpecificData": {"prefix": "dead", "nodeName": "Dead Co"}},
                    // provider native aktif
                    {"provider": "grok-cli", "isActive": true, "providerSpecificData": {}}
                ]
            }),
            "/api/models/custom" => serde_json::json!({
                "models": [
                    {"providerAlias": "openai-compatible-chat-ih", "id": "deepseek-v4.1", "type": "llm"},
                    {"providerAlias": "openai-compatible-chat-ih", "id": "glm-5.3", "type": "llm"},
                    {"providerAlias": "openai-compatible-chat-ih", "id": "tts-x", "type": "tts"},
                    {"providerAlias": "openai-compatible-chat-dead", "id": "zombie", "type": "llm"}
                ]
            }),
            "/api/models/disabled" => serde_json::json!({"disabled": {"ih": ["glm-5.3"]}}),
            "/api/models" => serde_json::json!({
                "models": [
                    {"provider": "grok-cli", "model": "grok-4.7", "routedModel": "gcli/grok-4.7"},
                    {"provider": "google-tts", "model": "af", "routedModel": "google-tts/af"}
                ]
            }),
            other => return Err(format!("unexpected {other}")),
        })
    }

    #[test]
    fn hanya_provider_aktif_yang_menyumbang_model() {
        let catalog = collect_with(fixture);
        let ids = catalog.all_models();
        assert!(ids.iter().any(|m| m == "ih/deepseek-v4.1"), "model custom muncul");
        assert!(!ids.iter().any(|m| m.starts_with("dead/")), "koneksi mati tidak menyumbang");
    }

    #[test]
    fn node_compatible_strict_hanya_model_custom_dan_llm() {
        let catalog = collect_with(fixture);
        let ih = catalog.groups.iter().find(|g| g.id == "ih").expect("grup ih");
        assert_eq!(ih.name, "Inferhub", "nama dari nodeName, bukan prefix");
        assert_eq!(ih.models, vec!["ih/deepseek-v4.1".to_string()], "tts dibuang, glm disabled");
    }

    #[test]
    fn provider_native_memakai_registry_dan_provider_lain_diabaikan() {
        let catalog = collect_with(fixture);
        let gcli = catalog.groups.iter().find(|g| g.id == "gcli").expect("grup gcli");
        assert_eq!(gcli.name, "Grok CLI");
        assert_eq!(gcli.models, vec!["gcli/grok-4.7".to_string()]);
        assert!(!catalog.all_models().iter().any(|m| m.starts_with("google-tts/")));
    }

    #[test]
    fn sumber_gagal_dilaporkan_bukan_panic() {
        let catalog = collect_with(|_| Err("connection refused".into()));
        assert!(catalog.groups.is_empty());
        assert_eq!(catalog.total, 0);
        assert!(catalog.error.unwrap().contains("connection refused"));
    }
}
