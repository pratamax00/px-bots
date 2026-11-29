use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use ureq::Agent;

const UA: &str = "px-monitor/1.2.2 (rust-ureq)";

#[derive(Clone, Debug)]
pub struct Account {
    pub email: String,
    pub key: String,
    pub machine_id: String,
    pub org_id: String,
}

#[derive(Clone, Debug)]
pub struct Fleet {
    pub accounts: Vec<Account>,
    pub url: String,
}

impl Fleet {
    pub fn load_from_vault(vault_dir: &str) -> Self {
        let mut accounts = Vec::new();
        let paths = match fs::read_dir(vault_dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().and_then(|s| s.to_str()) == Some("env")
                        && p.file_name()
                            .and_then(|s| s.to_str())
                            .map(|s| s.starts_with("instabox") || s == "runtime.env")
                            .unwrap_or(false)
                })
                .collect::<Vec<PathBuf>>(),
            Err(_) => Vec::new(),
        };

        for p in paths {
            if let Ok(content) = fs::read_to_string(&p) {
                let mut email = String::new();
                let mut key = String::new();
                let mut mid = String::new();
                let mut oid = String::new();

                for line in content.lines() {
                    let line = line.trim();
                    if line.starts_with('#') || !line.contains('=') {
                        continue;
                    }
                    let parts: Vec<&str> = line.splitn(2, '=').collect();
                    if parts.len() == 2 {
                        let k = parts[0].trim();
                        let v = parts[1].trim();
                        match k {
                            "INSTABOX_EMAIL" => email = v.to_string(),
                            "INSTABOX_API_KEY" => key = v.to_string(),
                            "INSTABOX_MACHINE_ID" => mid = v.to_string(),
                            "INSTABOX_ORG_ID" => oid = v.to_string(),
                            _ => {}
                        }
                    }
                }
                if !key.is_empty() {
                    accounts.push(Account {
                        email: if email.is_empty() { "unknown".into() } else { email },
                        key,
                        machine_id: mid,
                        org_id: oid,
                    });
                }
            }
        }

        accounts.sort_by(|a, b| a.email.cmp(&b.email));

        Self {
            accounts,
            url: "https://api.instabox.sh".to_string(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
    }
}

#[derive(Clone)]
pub struct MachineSummary {
    pub index: usize,
    pub email: String,
    pub machine_id: String,
    pub name: String,
    pub state: String,
    pub ready: bool,
    pub vcpus: i64,
    pub mem_gb: i64,
    pub disk_gb: i64,
    pub last_activity: String,
    pub max_run_min: i64,
    pub auto_suspend_min: i64,
    pub oom_kills: i64,
}

pub fn fetch_machine_summary(http: &Agent, fleet: &Fleet, idx: usize) -> Result<MachineSummary, String> {
    let acc = fleet.accounts.get(idx).ok_or_else(|| "Account not found".to_string())?;
    let url = format!("{}/v1/machines/{}", fleet.url, acc.machine_id);
    let resp = match http
        .get(&url)
        .set("X-API-Key", &acc.key)
        .set("Accept", "application/json")
        .set("User-Agent", UA)
        .set("Connection", "close")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            return Err(format!("HTTP {code}: {body}"));
        }
        Err(e) => return Err(format!("{e}")),
    };

    let v: Value = resp.into_json().map_err(|e| format!("JSON decode failed: {e}"))?;
    let m = v.get("machine").unwrap_or(&v);

    let state = m.get("state").and_then(Value::as_str).unwrap_or("unknown").to_string();
    let ready = m.pointer("/runtime/ready").and_then(Value::as_bool).unwrap_or(false);
    let name = m.get("name").and_then(Value::as_str).unwrap_or("instabox").to_string();
    let vcpus = m.pointer("/spec/vcpus").and_then(Value::as_i64).unwrap_or(4);
    let mem_gb = m.pointer("/spec/memMiB").and_then(Value::as_i64).unwrap_or(8192) / 1024;
    let disk_gb = m.pointer("/spec/persistentDiskGiB").and_then(Value::as_i64).unwrap_or(20);
    let max_run_min = m.get("maxRunMinutes").and_then(Value::as_i64).unwrap_or(120);
    let auto_suspend_min = m.get("autoSuspendAfterSeconds").and_then(Value::as_i64).unwrap_or(1800) / 60;
    let oom_kills = m.get("oomKills").and_then(Value::as_i64).unwrap_or(0);

    let last_activity = if state == "running" {
        m.get("runStartedAt").and_then(Value::as_str).unwrap_or("—").to_string()
    } else {
        m.get("autoSuspendedAt").and_then(Value::as_str).unwrap_or("—").to_string()
    };

    Ok(MachineSummary {
        index: idx,
        email: acc.email.clone(),
        machine_id: acc.machine_id.clone(),
        name,
        state,
        ready,
        vcpus,
        mem_gb,
        disk_gb,
        last_activity,
        max_run_min,
        auto_suspend_min,
        oom_kills,
    })
}

pub fn control_machine(http: &Agent, fleet: &Fleet, idx: usize, action: &str) -> Result<String, String> {
    let acc = fleet.accounts.get(idx).ok_or_else(|| "Account not found".to_string())?;
    let path = if action == "start" {
        format!("{}/v1/machines/{}/start", fleet.url, acc.machine_id)
    } else {
        format!("{}/v1/machines/{}/suspend", fleet.url, acc.machine_id)
    };

    let idem = format!(
        "pxmon-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let req = http
        .post(&path)
        .set("X-API-Key", &acc.key)
        .set("Idempotency-Key", &idem)
        .set("Accept", "application/json")
        .set("User-Agent", UA)
        .set("Connection", "close");

    let res = if action == "suspend" {
        req.call().or_else(|_| {
            let stop_path = format!("{}/v1/machines/{}/stop", fleet.url, acc.machine_id);
            http.post(&stop_path)
                .set("X-API-Key", &acc.key)
                .set("Idempotency-Key", &idem)
                .set("Accept", "application/json")
                .set("User-Agent", UA)
                .set("Connection", "close")
                .call()
        })
    } else {
        req.call()
    };

    match res {
        Ok(_) => Ok(format!("Signal {action} sent to {}", acc.email)),
        Err(e) => Err(format!("{e}")),
    }
}

pub fn fetch_logs(http: &Agent, fleet: &Fleet, idx: usize) -> Result<String, String> {
    let acc = fleet.accounts.get(idx).ok_or_else(|| "Account not found".to_string())?;
    let url = format!("{}/v1/machines/{}/logs", fleet.url, acc.machine_id);
    let resp = match http
        .get(&url)
        .set("X-API-Key", &acc.key)
        .set("Accept", "application/json")
        .set("User-Agent", UA)
        .set("Connection", "close")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            return Err(format!("HTTP {code}: {body}"));
        }
        Err(e) => return Err(format!("{e}")),
    };

    let v: Value = resp.into_json().map_err(|e| format!("JSON decode failed: {e}"))?;
    let console = v.get("console").and_then(Value::as_str).unwrap_or("");
    if console.is_empty() {
        return Ok("No console logs available.".into());
    }

    let lines: Vec<&str> = console.lines().collect();
    let tail = if lines.len() > 15 {
        &lines[lines.len() - 15..]
    } else {
        &lines[..]
    };
    Ok(tail.join("\n"))
}
