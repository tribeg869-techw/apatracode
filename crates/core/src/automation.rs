//! Scheduled automations with minute-level fake-clock friendly scheduling.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationSchedule {
    Once { at_minute: i64 },
    Hourly { minute: u32 },
    Daily { hour: u32, minute: u32 },
}

impl AutomationSchedule {
    fn validate(self) -> Result<(), String> {
        match self {
            AutomationSchedule::Once { .. } => Ok(()),
            AutomationSchedule::Hourly { minute } if minute < 60 => Ok(()),
            AutomationSchedule::Daily { hour, minute } if hour < 24 && minute < 60 => Ok(()),
            _ => Err("invalid automation schedule time".into()),
        }
    }

    fn occurrence(self, now_minute: i64) -> Option<i64> {
        if now_minute < 0 {
            return None;
        }
        match self {
            AutomationSchedule::Once { at_minute } => {
                (now_minute >= at_minute).then_some(at_minute)
            }
            AutomationSchedule::Hourly { minute } => {
                (now_minute % 60 == minute as i64).then_some(now_minute)
            }
            AutomationSchedule::Daily { hour, minute } => {
                (now_minute % 1440 == hour as i64 * 60 + minute as i64).then_some(now_minute)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Automation {
    pub id: String,
    pub prompt: String,
    pub schedule: AutomationSchedule,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub last_run_minute: Option<i64>,
    /// Skip this automation while the network is metered (`APATRACODE_METERED`).
    #[serde(default)]
    pub unmetered_only: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AutomationStore {
    #[serde(default)]
    pub items: Vec<Automation>,
}

impl AutomationStore {
    pub fn load(data_dir: Option<&Path>) -> Self {
        let Some(data_dir) = data_dir else {
            return Self::default();
        };
        let path = data_dir.join("automations.json");
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, data_dir: Option<&Path>) -> Result<(), String> {
        let Some(data_dir) = data_dir else {
            return Ok(());
        };
        fs::create_dir_all(data_dir).map_err(|error| error.to_string())?;
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        apatracode_tools::file_util::atomic_write(
            &data_dir.join("automations.json"),
            format!("{text}\n").as_bytes(),
        )
    }

    pub fn add(
        &mut self,
        prompt: String,
        schedule: AutomationSchedule,
        workspace: Option<String>,
        model: Option<String>,
    ) -> Result<Automation, String> {
        self.add_with_unmetered(prompt, schedule, workspace, model, false)
    }

    pub fn add_with_unmetered(
        &mut self,
        prompt: String,
        schedule: AutomationSchedule,
        workspace: Option<String>,
        model: Option<String>,
        unmetered_only: bool,
    ) -> Result<Automation, String> {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() || prompt.chars().count() > 4000 {
            return Err("automation prompt must be 1-4000 characters".into());
        }
        schedule.validate()?;
        if let Some(model) = &model
            && !model.contains(':')
        {
            return Err("automation model must be `provider:model`".into());
        }
        let automation = Automation {
            id: uuid::Uuid::new_v4().to_string(),
            prompt,
            schedule,
            workspace,
            model,
            enabled: true,
            last_run_minute: None,
            unmetered_only,
        };
        self.items.push(automation.clone());
        Ok(automation)
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.items.len() != before
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Option<Automation> {
        let item = self.items.iter_mut().find(|item| item.id == id)?;
        item.enabled = enabled;
        Some(item.clone())
    }

    /// Enabled automations whose current occurrence has not run yet.
    pub fn due(&self, now_minute: i64) -> Vec<Automation> {
        self.items
            .iter()
            .filter(|item| item.enabled)
            .filter(|item| {
                item.schedule
                    .occurrence(now_minute)
                    .is_some_and(|occurrence| item.last_run_minute != Some(occurrence))
            })
            .cloned()
            .collect()
    }

    pub fn mark_run(&mut self, id: &str, now_minute: i64) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id)
            && let Some(occurrence) = item.schedule.occurrence(now_minute)
        {
            item.last_run_minute = Some(occurrence);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hourly_and_daily_occurrence_safety() {
        let mut store = AutomationStore::default();
        let hourly = store
            .add(
                "hourly".into(),
                AutomationSchedule::Hourly { minute: 5 },
                None,
                None,
            )
            .unwrap();
        store
            .add(
                "daily".into(),
                AutomationSchedule::Daily {
                    hour: 2,
                    minute: 30,
                },
                None,
                None,
            )
            .unwrap();
        assert!(store.due(4).is_empty());
        assert_eq!(store.due(65).len(), 1);
        store.mark_run(&hourly.id, 65);
        assert!(
            store.due(65).is_empty(),
            "same occurrence must not run twice"
        );
        assert!(store.due(66).is_empty());
        assert_eq!(store.due(125).len(), 1);
        assert_eq!(store.due(150).len(), 1, "daily 02:30");
        assert!(store.due(150).iter().all(|item| item.prompt == "daily"));
    }

    #[test]
    fn once_pause_remove_and_persistence_are_safe_across_restart() {
        let dir = std::env::temp_dir().join(format!(
            "automation-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = AutomationStore::default();
        let once = store
            .add(
                "once".into(),
                AutomationSchedule::Once { at_minute: 100 },
                None,
                None,
            )
            .unwrap();
        assert!(store.due(99).is_empty());
        assert_eq!(store.due(100).len(), 1);
        store.mark_run(&once.id, 100);
        store.save(Some(&dir)).unwrap();
        let mut loaded = AutomationStore::load(Some(&dir));
        assert!(
            loaded.due(101).is_empty(),
            "restart must not duplicate once"
        );
        loaded.set_enabled(&once.id, false).unwrap();
        let second = loaded
            .add(
                "second".into(),
                AutomationSchedule::Once { at_minute: 1 },
                None,
                None,
            )
            .unwrap();
        loaded.set_enabled(&second.id, false);
        assert!(loaded.due(10).is_empty(), "paused automations do not run");
        assert!(loaded.remove(&second.id));
        assert!(!loaded.remove(&second.id));
        assert!(
            loaded
                .add(
                    "".into(),
                    AutomationSchedule::Once { at_minute: 1 },
                    None,
                    None
                )
                .is_err()
        );
        assert!(
            loaded
                .add(
                    "bad".into(),
                    AutomationSchedule::Daily {
                        hour: 25,
                        minute: 0
                    },
                    None,
                    None
                )
                .is_err()
        );
    }
}
