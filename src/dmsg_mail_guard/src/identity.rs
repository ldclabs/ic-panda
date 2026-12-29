//! Whom a message claims to come from: people this account writes with, and whoever runs its mailbox.

use crate::links::{ParsedSender, is_freemail_domain, registrable_domain};
use crate::skeleton::visual_skeleton;
use crate::text::{is_cjk_char, is_url_delimiter, normalize};
use crate::types::{CorrespondentOracle, GuardMessage};

/// Words in the names of departments and companies. Many senders share such a name.
const ORGANIZATION_WORDS: &[&str] = &[
    "account",
    "accounting",
    "accounts",
    "admin",
    "bank",
    "billing",
    "care",
    "center",
    "client",
    "club",
    "company",
    "customer",
    "department",
    "desk",
    "finance",
    "gmbh",
    "group",
    "help",
    "hr",
    "inc",
    "info",
    "it",
    "llc",
    "ltd",
    "mail",
    "marketing",
    "news",
    "newsletter",
    "office",
    "order",
    "orders",
    "payable",
    "payroll",
    "press",
    "receivable",
    "sales",
    "security",
    "service",
    "services",
    "shop",
    "store",
    "studio",
    "support",
    "system",
    "team",
    "the",
];

/// The same for names written without spaces.
const ORGANIZATION_WORDS_CJK: &[&str] = &[
    "部",
    "店",
    "中心",
    "公司",
    "客服",
    "会社",
    "团队",
    "團隊",
    "售后",
    "销售",
    "财务",
    "服务",
    "服務",
    "事務局",
    "サポート",
    "センター",
];

/// The form of a person's full name to look it up by, whatever its word order, case and accents, or
/// `None` for a first name alone or the name of an office. Lookalike letters count as the same.
pub fn person_key(name: &str) -> Option<String> {
    let name = normalize(name).to_lowercase();
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .collect();
    if words.iter().all(|word| word.chars().all(is_cjk_char)) {
        let whole = words.concat();
        let is_name = (2..=16).contains(&whole.chars().count())
            && !ORGANIZATION_WORDS_CJK
                .iter()
                .any(|word| whole.contains(word));
        return is_name.then_some(whole);
    }
    let full = words.iter().filter(|word| word.chars().count() >= 2);
    if full.count() < 2
        || words
            .iter()
            .any(|word| ORGANIZATION_WORDS.binary_search(word).is_ok())
    {
        return None;
    }
    let mut words: Vec<String> = words.into_iter().map(visual_skeleton).collect();
    words.sort_unstable();
    Some(words.join(" "))
}

/// Someone else's name on a message.
pub(crate) struct BorrowedName {
    /// An address that person does write from.
    pub known_address: String,
    /// The sender poses as the person, with a mailbox anyone can open or an address in that name.
    /// Services that write on behalf of people (`Alice Chen <notifications@github.com>`) do neither,
    /// and what a person publishes comes as a list.
    pub personal: bool,
}

/// Tell whether `sender` uses the name of a person this account knows by other addresses.
pub(crate) fn borrowed_name(
    msg: &GuardMessage<'_>,
    sender: &ParsedSender,
    oracle: &dyn CorrespondentOracle,
) -> Option<BorrowedName> {
    let known = oracle.addresses_of_person(&person_key(&sender.display_name)?);
    let anyone = is_freemail_domain(&sender.registrable);
    let own_address = |address: &String| {
        let domain = address.rsplit_once('@').map_or("", |(_, domain)| domain);
        *address == sender.address
            || (msg.auth.proves_author()
                && !anyone
                && registrable_domain(domain) == sender.registrable)
    };
    if sender.address.is_empty() || known.iter().any(own_address) {
        return None;
    }
    let name = normalize(&sender.display_name).to_lowercase();
    let in_that_name = name
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.len() >= 3 && sender.local.contains(word));
    Some(BorrowedName {
        known_address: known.into_iter().next()?,
        personal: anyone || (in_that_name && !msg.has_list_headers),
    })
}

/// True if a display name shows `domain`, alone or in an address (`corp.org IT Support`).
pub(crate) fn names_domain(display_name: &str, domain: &str) -> bool {
    domain.contains('.')
        && display_name
            .split(|c: char| is_url_delimiter(c) || is_cjk_char(c) || matches!(c, ',' | ';' | ':'))
            .map(|word| word.trim_matches(['.', '@', '-']))
            .map(|word| word.rsplit_once('@').map_or(word, |(_, domain)| domain))
            .any(|word| word.contains('.') && registrable_domain(word) == domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn organization_words_are_strictly_sorted() {
        assert!(ORGANIZATION_WORDS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn a_full_name_is_the_same_in_any_order_case_and_script_trick() {
        let alice = person_key("Alice Chen");
        assert!(alice.is_some());
        for name in [
            "CHEN, Alice",
            "alice  chen",
            "\"Alice Chen\"",
            "Аlice Chen",
            "Álice Chen",
        ] {
            assert_eq!(person_key(name), alice, "{name}");
        }
        assert_eq!(person_key("山田 太郎"), person_key("山田太郎"));
        assert_eq!(person_key("佐々木 健"), person_key("佐々木健"));
        assert_ne!(person_key("Alice Chen (via Google Docs)"), alice);
        for name in [
            "",
            "Alice",
            "A. Chen",
            "Support Team",
            "Acme Billing",
            "王",
            "客服中心",
        ] {
            assert_eq!(person_key(name), None, "{name}");
        }
    }
}
