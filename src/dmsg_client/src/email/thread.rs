//! Resolve one conversation from account-local headers without opening message bodies.
use super::*;

impl Client {
    /// Oldest first. Only ordinary mail participates; a screener decision or trash move
    /// applies to the selected message independently of any claimed reply headers.
    pub fn email_thread(&self, email_id: &str) -> Result<Vec<EmailMessageSummary>> {
        self.migrate_email_cache()?;
        let mut rows = Vec::new();
        let mut members: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut start = None;
        for key in self.workspace.store.sealed_keys(EMAIL_ITEM_PREFIX)? {
            let Ok(Some(item)) = self.load_cached_email(&key[EMAIL_ITEM_PREFIX.len()..]) else {
                continue;
            };
            if !matches!(item.summary.folder.as_str(), "inbox" | "sent" | "archive") {
                continue;
            }
            let index = rows.len();
            if item.summary.email_id == email_id {
                start = Some(index);
            }
            let links = item.thread_links();
            for link in &links {
                members.entry(link.clone()).or_default().push(index);
            }
            rows.push((item.summary, links));
        }

        let mut pending: Vec<_> = start.into_iter().collect();
        let mut visited = BTreeSet::new();
        while let Some(index) = pending.pop() {
            if visited.insert(index) {
                for link in &rows[index].1 {
                    pending.extend(members.remove(link).into_iter().flatten());
                }
            }
        }
        let mut messages: Vec<_> = rows
            .into_iter()
            .enumerate()
            .filter(|(index, _)| visited.contains(index))
            .map(|(_, (summary, _))| summary)
            .collect();
        messages.sort_by(|a, b| a.date_ms.cmp(&b.date_ms).then(a.email_id.cmp(&b.email_id)));
        Ok(messages)
    }
}

impl CachedEmailItem {
    fn thread_links(&self) -> Vec<String> {
        let mut links = vec![format!("dmsg:{}", wire_email_id(&self.summary.email_id))];
        if let Some(id) = self
            .summary
            .thread_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            links.push(format!("dmsg:{}", wire_email_id(id)));
        }
        // Older copies already retain Message-ID and In-Reply-To. References can
        // bridge siblings even when the parent is missing from this device.
        for raw in self
            .message_id
            .iter()
            .chain(&self.in_reply_to)
            .chain(&self.references)
        {
            let bare = (!raw.contains('<')).then(|| raw.trim());
            let bracketed = raw
                .split('<')
                .skip(1)
                .filter_map(|part| part.split_once('>').map(|(id, _)| id));
            for id in bare.into_iter().chain(bracketed) {
                if id
                    .split_once('@')
                    .is_some_and(|(left, right)| !left.is_empty() && !right.is_empty())
                    && !id.contains(['<', '>', '(', ')'])
                    && !id.chars().any(|c| c.is_control() || c.is_whitespace())
                {
                    links.push(format!("rfc:{id}"));
                } else if self.summary.source != "smtp_inbound"
                    && validate_email_id(wire_email_id(id)).is_ok()
                {
                    links.push(format!("dmsg:{}", wire_email_id(id)));
                }
            }
        }
        links
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn thread_joins_rfc_replies_and_native_ids_across_folders() {
        let dir = crate::testing::TempDir::new();
        let client = crate::testing::unlocked(&dir.0, false, None);
        let cases = [
            ("a", "inbox", "<root@site> (mailer@host)", "", "", ""),
            ("b", "sent", "<answer@relay>", "<root@site>", "", "a"),
            (
                "c",
                "archive",
                "<last@site>",
                "<missing@site>",
                "<answer@relay>",
                "",
            ),
            ("d", "inbox", "", "", "", "a"),
            ("e", "inbox", "<other@site> (mailer@host)", "", "", ""),
            ("f", "trash", "", "<root@site>", "", ""),
            ("g", "screener", "", "<root@site>", "", ""),
        ];
        for (date, (id, folder, message, parent, ancestor, thread)) in cases.iter().enumerate() {
            let mut item: CachedEmailItem = serde_json::from_value(json!({
                "summary": {"email_id":id,"folder":folder,"source":"smtp_inbound","from":"someone",
                    "subject":"Same subject","snippet":"","date_ms":date,"stored_at":date,"read":true,
                    "starred":false,"has_attachments":false,"bytes":0,"security_tier":"external_tls",
                    "pq_effective":false,"signature_verified":false,"post_quantum_signed":false,"thread_id":thread},
                "cc":[],"bcc":[],"body_cached":false,"message_id":message,"in_reply_to":parent
            })).unwrap();
            if !ancestor.is_empty() {
                item.references.push(ancestor.to_string());
            }
            client.save_cached_email(&item).unwrap();
        }
        let ids = |id| {
            client
                .email_thread(id)
                .unwrap()
                .into_iter()
                .map(|row| row.email_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("c"), ["a", "b", "c", "d"]);
        assert_eq!(ids("a"), ids("d"));
        assert_eq!(ids("e"), ["e"]);
        assert!(ids("g").is_empty());
    }
}
