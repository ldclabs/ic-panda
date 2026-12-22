//! One list of what has not left this device yet or waits for its owner.
use crate::{Client, retry::Retry};
use dmsg_types::Result;
use serde_json::{Value, json};

impl Client {
    /// Queued mail, mailbox marks, channel messages and contact rules that an
    /// attempt left behind, those needing the owner first. Every row has
    /// `kind`, `id`, `subject`, `created_at`, `error`, `retry_at` and
    /// `attention`; a mail or mark row also says which actions it offers.
    ///
    /// # Errors
    /// Refuses a locked workspace.
    pub fn pending_work(&self) -> Result<Value> {
        let mut rows = Vec::new();
        if let Value::Array(jobs) = self.email_outbox()? {
            for mut job in jobs {
                if job["kind"].is_null() {
                    job["kind"] = "mail".into();
                    let state = job["state"].as_str().unwrap_or_default();
                    job["attention"] = (!matches!(
                        state,
                        "queued" | "prepared" | "submitting" | "retry_wait" | "paused"
                    ))
                    .into();
                } else {
                    job["attention"] = true.into();
                }
                rows.push(job);
            }
        }
        for (intent, attention) in self.unsent_messages(crate::now_ms())? {
            let name = self.channel_name(&intent.channel)?;
            rows.push(json!({
                "kind": "channel", "id": intent.id, "channel": intent.channel, "subject": name,
                "created_at": intent.created_at, "state": "unsent", "error": intent.error,
                "retry_at": if attention { 0 } else { intent.retry_at }, "attention": attention,
            }));
        }
        let rules = self.contact_projection_status()?;
        if let Some(code) = rules["last_error"].as_str()
            && rules["pending_jobs"].as_u64().is_some_and(|jobs| jobs > 0)
        {
            rows.push(json!({
                "kind": "contacts", "id": "contacts", "subject": "", "created_at": 0,
                "count": rules["pending_jobs"],
                "state": "retry_wait", "error": code, "retry_at": rules["retry_at"],
                "attention": !Retry::of_code(code).automatic() && code != "VERSION_CONFLICT",
            }));
        }
        rows.sort_by_key(|row| (row["attention"] != true, row["created_at"].as_u64()));
        Ok(rows.into())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::{TempDir, joined_channel, unlocked};

    #[test]
    fn a_failed_channel_message_is_listed_with_its_channel() {
        let dir = TempDir::new();
        let mut c = unlocked(&dir.0, false, None);
        let channel = "ab".repeat(32);
        joined_channel(&mut c, &channel);
        let mut first = c.queue_message(&channel, "first").unwrap();
        let mut second = c.queue_message(&channel, "second").unwrap();
        // Nothing has failed yet.
        assert_eq!(c.pending_work().unwrap(), serde_json::json!([]));

        second.error = Some("DEVICE_NOT_APPROVED".into());
        first.error = Some("NETWORK_UNAVAILABLE".into());
        first.retry_at = 42;
        for intent in [&first, &second] {
            c.save_message_intent(intent).unwrap();
        }
        let rows = c.pending_work().unwrap();
        assert_eq!(rows[0]["id"], second.id);
        assert_eq!(rows[0]["attention"], true);
        assert_eq!(rows[1]["id"], first.id);
        assert_eq!(rows[1]["attention"], false);
        assert_eq!(rows[1]["retry_at"], 42);
        assert_eq!(rows[1]["kind"], "channel");
        assert_eq!(rows[1]["channel"], channel);
    }
}
