//! Device-local controls. Changing one automation never deletes a draft or journal.
use super::*;

const SETTINGS: &str = "email-automation";

fn default_true() -> bool {
    true
}

/// Independent automation choices in one encrypted account workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailAutomation {
    /// Use the durable queue for eligible submissions and resume it automatically.
    pub send: bool,
    /// Replay pending mailbox changes when synchronizing.
    pub replay: bool,
    /// Enforce the automatic body cache budget.
    pub evict: bool,
    /// Fold suspected spam into a collapsible group in Screener and open inboxes.
    #[serde(default = "default_true")]
    pub fold_suspected_spam: bool,
}

impl Default for MailAutomation {
    fn default() -> Self {
        Self {
            send: false,
            replay: true,
            // Only copies the relay can return go, and only over the budget.
            evict: true,
            fold_suspected_spam: true,
        }
    }
}

impl Client {
    /// Read without refreshing any remote state.
    pub fn mail_automation(&self) -> Result<MailAutomation> {
        Ok(self
            .workspace
            .private(self.keys()?, SETTINGS)?
            .unwrap_or_default())
    }

    /// Change only the selected flag. Other settings and pending work survive.
    pub fn set_mail_automation(&self, feature: &str, enabled: bool) -> Result<MailAutomation> {
        ensure(!self.is_local(), Error::Forbidden)?;
        let mut flags = self.mail_automation()?;
        match feature {
            "send" => flags.send = enabled,
            "replay" => flags.replay = enabled,
            "evict" => flags.evict = enabled,
            "fold_suspected_spam" => flags.fold_suspected_spam = enabled,
            _ => return Err(dmsg_types::invalid("mail automation")),
        }
        self.workspace.put_private(self.keys()?, SETTINGS, &flags)?;
        Ok(flags)
    }
}
