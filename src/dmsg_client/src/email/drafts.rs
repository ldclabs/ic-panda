//! Unfinished mail on this device: one encrypted record per draft, and a head
//! with the open composer and the editor's revision.
use super::*;
use crate::{drafts::DraftSave, upload::random_hex, workspace::unreadable};
use serde_json::{Map, Value};

const HEAD: &str = "email-editor:v2";
const DRAFT: &str = "email-draft:";
/// Every draft in one record, written before drafts had their own.
const SINGLE: &str = "email-editor:v1";
const MAX_DRAFT_RECORD: usize = MAX_EMAIL_NATIVE_BYTES + 1024;

#[derive(Serialize, Deserialize, Default)]
struct Head {
    revision: u64,
    /// The last revision whose draft was queued or returned by the core.
    consumed: u64,
    /// The editor state without its drafts, as the host wrote it.
    state: String,
    /// Draft key to its random record name and the digest of its content. The
    /// key can name a recipient, so it stays inside this sealed record.
    drafts: BTreeMap<String, (String, Hash)>,
}

fn digest(value: &str) -> Hash {
    dmsg_protocol::digest("dmsg/email-draft/1", &value)
}

/// The host's editor state, split into its drafts and the rest.
fn split(state: &str) -> Result<(String, BTreeMap<String, String>)> {
    let invalid = |_| dmsg_types::invalid("email draft");
    let mut state: Map<String, Value> = serde_json::from_str(state).map_err(invalid)?;
    let drafts = match state.remove("drafts") {
        None => BTreeMap::new(),
        Some(Value::Object(drafts)) => drafts
            .into_iter()
            .map(|(key, value)| (key, value.to_string()))
            .collect(),
        Some(_) => return Err(dmsg_types::invalid("email draft")),
    };
    Ok((Value::Object(state).to_string(), drafts))
}

impl Client {
    fn editor_head(&self) -> Result<Option<Head>> {
        self.workspace
            .private_bounded(self.keys()?, HEAD, MAX_DRAFT_RECORD)
    }

    fn single_editor(&self) -> Result<Option<(u64, String)>> {
        self.workspace
            .private_bounded(self.keys()?, SINGLE, MAX_DRAFT_RECORD)
    }

    /// This account's unfinished mail and open composer on this device. A
    /// damaged draft is left out; the others stay editable.
    pub fn email_editor_checkpoint(&self) -> Result<Option<(u64, String)>> {
        let keys = self.keys()?;
        let head = self.editor_head()?;
        let single = self.single_editor()?;
        let Some(head) = head else {
            return Ok(single);
        };
        let mut drafts = Map::new();
        for (key, (name, _)) in &head.drafts {
            let value = self.workspace.private_bounded::<String>(
                keys,
                &format!("{DRAFT}{name}"),
                MAX_DRAFT_RECORD,
            );
            match value {
                Ok(Some(value)) => {
                    let value = serde_json::from_str(&value).map_err(|_| Error::IntegrityFailed)?;
                    drafts.insert(key.clone(), value);
                }
                Ok(None) => {}
                Err(error) if unreadable(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let mut revision = head.revision;
        let mut state = head.state;
        // An earlier version ran on this workspace again and wrote its own record.
        if let Some((number, later)) = single {
            let (rest, more) = split(&later)?;
            for (key, value) in more {
                let value = serde_json::from_str(&value).map_err(|_| Error::IntegrityFailed)?;
                drafts.insert(key, value);
            }
            revision = revision.max(number);
            state = rest;
        }
        let mut state: Map<String, Value> =
            serde_json::from_str(&state).map_err(|_| Error::IntegrityFailed)?;
        state.insert("drafts".into(), Value::Object(drafts));
        Ok(Some((revision, Value::Object(state).to_string())))
    }

    /// Save the complete editor state; only the drafts that changed are written.
    /// A late autosave cannot revive a sent or discarded composition.
    ///
    /// # Errors
    /// Refuses malformed state and one revision with two different contents.
    pub fn save_email_editor_checkpoint(&self, revision: u64, state: &str) -> Result<DraftSave> {
        ensure_valid(
            revision > 0 && state.len() <= MAX_EMAIL_NATIVE_BYTES,
            "email draft",
        )?;
        let next = split(state)?;
        let head = self.editor_head()?;
        let single = self.single_editor()?;
        let stored = match (&head, &single) {
            (Some(head), Some((number, _))) => Some(head.revision.max(*number)),
            (Some(head), None) => Some(head.revision),
            (None, Some((number, _))) => Some(*number),
            (None, None) => None,
        };
        if let Some(stored) = stored {
            if stored > revision {
                let consumed = head.map_or(0, |head| head.consumed);
                return Ok(if revision <= consumed {
                    DraftSave::Consumed
                } else {
                    DraftSave::Stale
                });
            }
            if stored == revision {
                if let (Some(head), None) = (&head, &single) {
                    let same = head.state == next.0
                        && head.drafts.len() == next.1.len()
                        && next.1.iter().all(|(key, value)| {
                            head.drafts
                                .get(key)
                                .is_some_and(|(_, previous)| *previous == digest(value))
                        });
                    ensure(same, Error::VersionConflict)?;
                    return Ok(DraftSave::Saved);
                }
                if let Some((_, previous)) = self.email_editor_checkpoint()? {
                    ensure(split(&previous)? == next, Error::VersionConflict)?;
                    return Ok(DraftSave::Saved);
                }
            }
        }
        self.write_editor_from(head.unwrap_or_default(), revision, next, false)?;
        Ok(DraftSave::Saved)
    }

    /// Replace the editor because the core queued one of its drafts or returned
    /// a queued message to it. Belongs to the caller's commit.
    pub(super) fn consume_editor(&self, revision: u64, state: &Value) -> Result<()> {
        let next = revision.checked_add(1).ok_or(Error::VersionConflict)?;
        let old = self.editor_head()?.unwrap_or_default();
        self.write_editor_from(old, next, split(&state.to_string())?, true)
    }

    fn write_editor_from(
        &self,
        old: Head,
        revision: u64,
        (state, drafts): (String, BTreeMap<String, String>),
        consumed: bool,
    ) -> Result<()> {
        let keys = self.keys()?;
        let mut head = Head {
            revision,
            consumed: if consumed { revision - 1 } else { old.consumed },
            state,
            drafts: BTreeMap::new(),
        };
        self.workspace.store.atomic(|_| {
            let mut stale = old.drafts;
            for (key, value) in drafts {
                let content = digest(&value);
                let name = match stale.remove(&key) {
                    Some((name, previous)) if previous == content => name,
                    known => {
                        let name = known.map_or_else(random_hex, |(name, _)| name);
                        self.workspace.put_private_bounded(
                            keys,
                            &format!("{DRAFT}{name}"),
                            &value,
                            MAX_DRAFT_RECORD,
                        )?;
                        name
                    }
                };
                head.drafts.insert(key, (name, content));
            }
            for (name, _) in stale.into_values() {
                self.workspace.delete_private(&format!("{DRAFT}{name}"))?;
            }
            self.workspace.delete_private(SINGLE)?;
            self.workspace
                .put_private_bounded(keys, HEAD, &head, MAX_DRAFT_RECORD)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, unlocked};
    use serde_json::json;

    fn records(c: &Client) -> BTreeMap<String, String> {
        let store = &c.workspace.store;
        store
            .sealed_keys(DRAFT)
            .unwrap()
            .into_iter()
            .map(|name| (name.clone(), store.sealed(&name).unwrap().unwrap()))
            .collect()
    }

    fn drafts(c: &Client) -> Value {
        let (_, state) = c.email_editor_checkpoint().unwrap().unwrap();
        serde_json::from_str::<Value>(&state).unwrap()["drafts"].clone()
    }

    #[test]
    fn each_draft_has_its_own_record_and_only_a_change_writes_it() {
        let dir = TempDir::new();
        let c = unlocked(&dir.0, false, None);
        let state = |a: &str, b: &str| {
            json!({"version":1,"active":"a","drafts":{"a":{"body":a},"b":{"body":b}}}).to_string()
        };
        let save = |revision, state: &str| c.save_email_editor_checkpoint(revision, state);
        assert_eq!(save(1, &state("one", "two")), Ok(DraftSave::Saved));
        let first = records(&c);
        assert_eq!(first.len(), 2);
        assert_eq!(save(2, &state("three", "two")), Ok(DraftSave::Saved));
        let second = records(&c);
        let same = first.iter().filter(|(k, v)| second.get(*k) == Some(v));
        assert_eq!(same.count(), 1);

        assert_eq!(save(1, &state("late", "two")), Ok(DraftSave::Stale));
        assert_eq!(save(2, &state("three", "two")), Ok(DraftSave::Saved));
        assert_eq!(save(2, &state("other", "two")), Err(Error::VersionConflict));
        assert!(save(3, "not json").is_err());

        // A record that cannot be read costs its own draft, not the others.
        let lost = first.keys().find(|k| first[*k] == second[*k]).unwrap();
        c.workspace
            .store
            .set_sealed(lost, &second.values().next().unwrap()[..8])
            .unwrap();
        assert_eq!(drafts(&c), json!({"a":{"body":"three"}}));
        let kept = json!({"version":1,"drafts":{"a":{"body":"three"}}}).to_string();
        assert_eq!(save(3, &kept), Ok(DraftSave::Saved));
        assert_eq!(records(&c).len(), 1);
    }

    #[test]
    fn a_single_record_is_split_and_an_older_version_can_still_write_one() {
        let dir = TempDir::new();
        let c = unlocked(&dir.0, false, None);
        let single = |revision: u64, state: &Value| {
            c.workspace
                .put_private(c.keys().unwrap(), SINGLE, &(revision, state.to_string()))
                .unwrap();
        };
        single(
            4,
            &json!({"version":1,"active":"a","drafts":{"a":{"body":"old"}}}),
        );
        let (revision, state) = c.email_editor_checkpoint().unwrap().unwrap();
        assert_eq!(revision, 4);
        assert_eq!(
            c.save_email_editor_checkpoint(3, &state),
            Ok(DraftSave::Stale)
        );
        assert_eq!(
            c.save_email_editor_checkpoint(5, &state),
            Ok(DraftSave::Saved)
        );
        assert!(c.single_editor().unwrap().is_none());
        assert_eq!(drafts(&c), json!({"a":{"body":"old"}}));

        single(
            1,
            &json!({"version":1,"drafts":{"b":{"body":"older version"}}}),
        );
        assert_eq!(c.email_editor_checkpoint().unwrap().unwrap().0, 5);
        assert_eq!(
            drafts(&c),
            json!({"a":{"body":"old"},"b":{"body":"older version"}})
        );
        c.consume_editor(5, &json!({"version":1,"drafts":{}}))
            .unwrap();
        assert!(records(&c).is_empty());
        assert!(c.single_editor().unwrap().is_none());
        assert_eq!(
            c.save_email_editor_checkpoint(5, &state),
            Ok(DraftSave::Consumed)
        );
    }
}
