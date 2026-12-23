//! Synchronous auth transitions. Fallible checks precede stable writes.
use crate::store::*;
use candid::Principal;
use dmsg_protocol::{
    account_admission_message, authenticated, canonical, digest, expiry, passkey::*, verify,
};
use dmsg_runtime::storage::Stored;
use dmsg_types::{auth::*, user::AdmissionTicket, *};
use hmac::{KeyInit, Mac, SimpleHmac};
use serde_bytes::{ByteBuf, Bytes};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const REQUESTS_PER_CALLER: u8 = 8;
const MAX_RATE_CALLERS: usize = 100_000;
const PRUNE_PENDING_NORMAL: usize = 50;
const PRUNE_PENDING_PRESSURE: usize = 256;
pub(crate) const MAX_IDENTITIES_LIMIT: u64 = 500_000_000;
pub(crate) const MAX_DAILY_REGISTRATIONS_LIMIT: u32 = 10_000_000;
pub(crate) const MAX_REQUESTS_PER_MINUTE_LIMIT: u32 = 200_000;
pub(crate) const MAX_RENEWALS_PER_MINUTE_LIMIT: u32 = 200_000;
pub(crate) const MAX_CHALLENGES_LIMIT: u32 = 100_000;
/// RFC 8949 canonical CBOR prefix of `(1u8, "dmsg/auth-seed/v1", (salt: bstr32, id: bstr32))`.
const SEED_CBOR_PREFIX: &[u8] = b"\x83\x01\x71dmsg/auth-seed/v1\x82\x58\x20";
const BSTR32_HEADER: [u8; 2] = [0x58, 0x20];
/// Challenges a released client signs as they are.
const CHALLENGE_V2: &str = "dmsg/auth-challenge/v2";
/// Challenges signed through `passkey_challenge`.
const CHALLENGE_V3: &str = "dmsg/auth-challenge/v3";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    /// Work nothing vouches for: a v1 preparation, or a login with a
    /// credential the issuer does not know.
    Unproven,
    CompleteV1,
    CompleteV2,
    Renew,
}

/// Output of a successful session issuance/renewal before updating the certified witness map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IssuedGrant {
    pub caller: Principal,
    pub identity: Hash,
    pub public: ByteBuf,
    pub renewed_at: u64,
    pub expiration: u64,
}

/// True only for self-authenticating user/device principals (`SHA-224(DER) || 0x02`).
pub(crate) fn is_self_authenticating(caller: Principal) -> bool {
    let bytes = caller.as_slice();
    bytes.len() == 29 && bytes[28] == 2
}

pub(crate) fn require_device_caller(caller: Principal) -> Result<()> {
    authenticated(caller)?;
    ensure(is_self_authenticating(caller), Error::Forbidden)
}

pub(crate) fn validate_limits(l: &AuthLimits) -> Result<()> {
    ensure_valid(
        (1..=MAX_IDENTITIES_LIMIT).contains(&l.max_identities)
            && l.daily_registrations <= MAX_DAILY_REGISTRATIONS_LIMIT
            && l.requests_per_minute <= MAX_REQUESTS_PER_MINUTE_LIMIT
            && l.renewals_per_minute <= MAX_RENEWALS_PER_MINUTE_LIMIT
            && l.max_challenges <= MAX_CHALLENGES_LIMIT,
        "auth limits",
    )
}

pub(crate) fn validate_delegation_ttl(ttl_ms: u64) -> Result<()> {
    ensure_valid(
        (MIN_AUTH_TTL_MS..=MAX_AUTH_TTL_MS).contains(&ttl_ms),
        "delegation ttl",
    )
}

pub(crate) fn delegation_ttl_ms(cfg: &Config) -> u64 {
    cfg.delegation_ttl_ms.unwrap_or(AUTH_TTL_MS)
}

/// Leave at least half the shared budget for people who hold a Passkey. A
/// one-request budget can still prepare now and finish next minute.
fn unproven_budget(limits: &AuthLimits) -> u32 {
    (limits.requests_per_minute / 2).max(1)
}

fn can_rate_locked(
    t: &Transient,
    caller: Principal,
    now: u64,
    limits: &AuthLimits,
    request: Request,
) -> bool {
    let bucket = now / MINUTE;
    if request == Request::Renew {
        let used = if bucket > t.renew_minute {
            0
        } else {
            t.renewals
        };
        return used < limits.renewals_per_minute;
    }
    let rolled = bucket > t.minute;
    let requests = if rolled { 0 } else { t.requests };
    let unproven = if rolled { 0 } else { t.unproven };
    let (previous, callers_len) = if rolled {
        (None, 0)
    } else {
        (t.callers.get(&caller).copied(), t.callers.len())
    };
    let used = previous.unwrap_or(0);
    if used >= REQUESTS_PER_CALLER {
        return false;
    }
    if request != Request::CompleteV1 && previous.is_none() && callers_len >= MAX_RATE_CALLERS {
        return false;
    }
    if requests >= limits.requests_per_minute {
        return false;
    }
    request != Request::Unproven || unproven < unproven_budget(limits)
}

fn caller_hash_builder(salt: Option<Hash>, bucket: u64) -> CallerHashBuilder {
    match salt {
        Some(salt) => {
            let key = digest("dmsg/auth-rate-key/v1", &(salt, bucket));
            CallerHashBuilder::from_digest(&key)
        }
        None => CallerHashBuilder::default(),
    }
}

fn rate(caller: Principal, now: u64, limits: &AuthLimits, request: Request) -> Result<()> {
    let bucket = now / MINUTE;
    if request == Request::Renew {
        return TRANSIENT.with_borrow_mut(|t| {
            if bucket > t.renew_minute {
                t.renew_minute = bucket;
                t.renewals = 0;
            }
            ensure(
                t.renewals < limits.renewals_per_minute,
                Error::QuotaExceeded,
            )?;
            t.renewals += 1;
            Ok(())
        });
    }
    let needs_rekey = TRANSIENT.with_borrow(|t| {
        bucket > t.minute || (t.callers.is_empty() && t.callers.hasher().0 == [0; 16])
    });
    let next_hasher = needs_rekey.then(|| caller_hash_builder(with_config(|cfg| cfg.salt), bucket));
    TRANSIENT.with_borrow_mut(|t| {
        if bucket > t.minute {
            t.minute = bucket;
            t.requests = 0;
            t.unproven = 0;
            // The copy-only keys and counters drop in one deallocation, rekeyed per minute.
            t.callers = HashMap::with_hasher(next_hasher.expect("computed on rollover"));
        } else if let Some(hasher) = next_hasher
            && t.callers.is_empty()
        {
            t.callers = HashMap::with_hasher(hasher);
        }
        let previous = t.callers.get(&caller).copied();
        let used = previous.unwrap_or(0);
        ensure(used < REQUESTS_PER_CALLER, Error::QuotaExceeded)?;
        // v1 completions already hold a bounded live `pending` entry, so new callers
        // cannot crowd them out across minute boundaries without copying `pending`.
        ensure(
            request == Request::CompleteV1
                || previous.is_some()
                || t.callers.len() < MAX_RATE_CALLERS,
            Error::QuotaExceeded,
        )?;
        ensure(
            t.requests < limits.requests_per_minute,
            Error::QuotaExceeded,
        )?;
        if request == Request::Unproven {
            ensure(t.unproven < unproven_budget(limits), Error::QuotaExceeded)?;
            t.unproven += 1;
        }
        t.requests += 1;
        t.callers.insert(caller, used + 1);
        Ok(())
    })
}

fn challenge_key(salt: &Hash) -> Hash {
    TRANSIENT.with_borrow_mut(|t| {
        if let Some((cached_salt, key)) = t.challenge_key
            && cached_salt == *salt
        {
            return key;
        }
        let key = digest("dmsg/auth-challenge-key/v1", salt);
        t.challenge_key = Some((*salt, key));
        key
    })
}

#[allow(clippy::too_many_arguments)]
fn stateless_challenge_mac(
    version: &str,
    salt: &Hash,
    canister: Principal,
    caller: Principal,
    public_key: &[u8],
    action: AuthAction,
    client_nonce: &Hash,
    expires_at: u64,
) -> Hash {
    let key = challenge_key(salt);
    let mut mac = SimpleHmac::<Sha256>::new_from_slice(key.as_slice()).expect("32-byte HMAC key");
    mac.update(&canonical(&(
        version,
        canister,
        caller,
        Bytes::new(public_key),
        action,
        client_nonce,
        expires_at,
    )));
    Hash::new(mac.finalize().into_bytes().into())
}

/// What a stateless completion must have signed for the `challenge` it names;
/// `None` for one this canister did not issue for exactly these inputs.
#[allow(clippy::too_many_arguments)]
fn signed_challenge(
    salt: &Hash,
    canister: Principal,
    caller: Principal,
    public_key: &[u8],
    action: AuthAction,
    client_nonce: &Hash,
    expires_at: u64,
    challenge: &Hash,
) -> Option<Hash> {
    let issued = |version| {
        stateless_challenge_mac(
            version,
            salt,
            canister,
            caller,
            public_key,
            action,
            client_nonce,
            expires_at,
        ) == *challenge
    };
    if issued(CHALLENGE_V3) {
        Some(passkey_challenge(
            canister,
            public_key,
            action,
            client_nonce,
            expires_at,
            challenge,
        ))
    } else {
        issued(CHALLENGE_V2).then_some(*challenge)
    }
}

fn fast_public_matches_caller(der: &[u8], caller: Principal) -> bool {
    der.len() == 91
        && der.starts_with(P256_SPKI_PREFIX)
        && der[P256_SPKI_PREFIX.len()] == 4
        && Principal::self_authenticating(der) == caller
}

fn prune_pending_locked(t: &mut Transient, now: u64, max_steps: usize) -> usize {
    let mut removed = 0;
    for _ in 0..max_steps {
        let Some(&(expires, who)) = t.expirations.first() else {
            break;
        };
        if expires > now {
            break;
        }
        t.expirations.remove(&(expires, who));
        t.pending.remove(&who);
        removed += 1;
    }
    removed
}

pub(crate) fn prune_pending(now: u64, max_steps: usize) -> usize {
    TRANSIENT.with_borrow_mut(|t| prune_pending_locked(t, now, max_steps))
}

pub(crate) fn live_pending_count(now: u64) -> u64 {
    TRANSIENT.with_borrow(|t| {
        let expired = t
            .expirations
            .iter()
            .take_while(|&&(expires, _)| expires <= now)
            .count();
        t.pending.len().saturating_sub(expired) as u64
    })
}

/// Issue a stateless HMAC-bound challenge via `query` (0 cycles, no consensus write).
/// Released clients sign it as it is.
pub(crate) fn issue_challenge(
    caller: Principal,
    canister: Principal,
    input: StatelessChallengeRequest,
    now: u64,
) -> Result<AuthChallenge> {
    issue_stateless(CHALLENGE_V2, caller, canister, input, now)
}

/// As [`issue_challenge`], for clients that sign it through `passkey_challenge`.
pub(crate) fn issue_challenge_v3(
    caller: Principal,
    canister: Principal,
    input: StatelessChallengeRequest,
    now: u64,
) -> Result<AuthChallenge> {
    issue_stateless(CHALLENGE_V3, caller, canister, input, now)
}

fn issue_stateless(
    version: &str,
    caller: Principal,
    canister: Principal,
    input: StatelessChallengeRequest,
    now: u64,
) -> Result<AuthChallenge> {
    require_device_caller(caller)?;
    hardware_public(&input.public_key)?;
    ensure(
        Principal::self_authenticating(&input.public_key) == caller,
        Error::Forbidden,
    )?;
    let salt = with_config(|cfg| -> Result<Hash> {
        let salt = cfg
            .salt
            .ok_or_else(|| Error::Unavailable("auth initialization".into()))?;
        let limits = AuthLimits::from(cfg.limits.clone());
        check_interactive_rate(caller, &limits, now)?;
        if input.action == AuthAction::Register {
            check_registration(caller, cfg, &limits, now)?;
        }
        Ok(salt)
    })?;
    let expires_at = now.checked_add(CHALLENGE_TTL_MS).ok_or(Error::Expired)?;
    let challenge = stateless_challenge_mac(
        version,
        &salt,
        canister,
        caller,
        &input.public_key,
        input.action,
        &input.client_nonce,
        expires_at,
    );
    Ok(AuthChallenge {
        challenge,
        expires_at,
        action: input.action,
    })
}

/// Legacy v1 stateful challenge preparation (retained for backward compatibility).
pub(crate) fn prepare(
    caller: Principal,
    canister: Principal,
    input: ChallengeRequest,
    now: u64,
) -> Result<AuthChallenge> {
    require_device_caller(caller)?;
    hardware_public(&input.public_key)?;
    ensure(
        Principal::self_authenticating(&input.public_key) == caller,
        Error::Forbidden,
    )?;
    let (salt, limits) = with_config(|cfg| (cfg.salt, AuthLimits::from(cfg.limits.clone())));
    let salt = salt.ok_or_else(|| Error::Unavailable("auth initialization".into()))?;
    ensure(limits.max_challenges > 0, Error::QuotaExceeded)?;
    TRANSIENT.with_borrow_mut(|t| {
        let limit = limits.max_challenges as usize;
        let steps = if t.pending.len() >= limit {
            PRUNE_PENDING_PRESSURE
        } else {
            PRUNE_PENDING_NORMAL
        };
        prune_pending_locked(t, now, steps);
        ensure(
            t.pending.contains_key(&caller) || t.pending.len() < limit,
            Error::QuotaExceeded,
        )
    })?;
    rate(caller, now, &limits, Request::Unproven)?;
    let nonce = next_nonce().ok_or(Error::QuotaExceeded)?;
    let expires_at = now.checked_add(CHALLENGE_TTL_MS).ok_or(Error::Expired)?;
    let key = challenge_key(&salt);
    let mut mac = SimpleHmac::<Sha256>::new_from_slice(key.as_slice()).expect("32-byte HMAC key");
    mac.update(&canonical(&(
        "dmsg/auth-challenge/v1",
        canister,
        caller,
        &input,
        nonce,
        expires_at,
    )));
    let challenge = AuthChallenge {
        challenge: Hash::new(mac.finalize().into_bytes().into()),
        expires_at,
        action: input.action,
    };
    remove_pending(caller);
    TRANSIENT.with_borrow_mut(|t| {
        t.expirations.insert((expires_at, caller));
        t.pending.insert(
            caller,
            Pending {
                public: input.public_key,
                challenge: challenge.clone(),
                nonce,
            },
        );
    });
    Ok(challenge)
}

/// The budget a login completion spends: `known` for a credential the issuer
/// knows. Anyone can make up others, so those share the unproven part.
fn login_budget(known: Request, response: &PasskeyResponse) -> Result<Request> {
    let id = credential_hash(&response.credential_id)?;
    Ok(if has_identity(&id) {
        known
    } else {
        Request::Unproven
    })
}

fn pending(
    caller: Principal,
    challenge: &Hash,
    action: AuthAction,
    request: Request,
    now: u64,
) -> Result<Pending> {
    require_device_caller(caller)?;
    let p = TRANSIENT
        .with_borrow(|t| t.pending.get(&caller).cloned())
        .ok_or(Error::AuthRequired)?;
    expiry(now, p.challenge.expires_at, CHALLENGE_TTL_MS)?;
    ensure(
        p.challenge.action == action && p.challenge.challenge == *challenge,
        Error::IntegrityFailed,
    )?;
    let limits = with_config(|cfg| AuthLimits::from(cfg.limits.clone()));
    rate(caller, now, &limits, request)?;
    Ok(p)
}

/// When the challenge was issued, and what the person must have signed for it.
#[allow(clippy::too_many_arguments)]
fn verify_stateless(
    caller: Principal,
    canister: Principal,
    public_key: &[u8],
    client_nonce: &Hash,
    expires_at: u64,
    challenge: &Hash,
    action: AuthAction,
    request: Request,
    now: u64,
) -> Result<(u64, Hash)> {
    require_device_caller(caller)?;
    hardware_public(public_key)?;
    ensure(
        Principal::self_authenticating(public_key) == caller,
        Error::Forbidden,
    )?;
    expiry(now, expires_at, CHALLENGE_TTL_MS)?;
    let (salt, limits) = with_config(|cfg| (cfg.salt, AuthLimits::from(cfg.limits.clone())));
    let salt = salt.ok_or_else(|| Error::Unavailable("auth initialization".into()))?;
    let signed = signed_challenge(
        &salt,
        canister,
        caller,
        public_key,
        action,
        client_nonce,
        expires_at,
        challenge,
    )
    .ok_or(Error::IntegrityFailed)?;
    ensure(!has_used_challenge(&signed), Error::AuthRequired)?;
    rate(caller, now, &limits, request)?;
    Ok((expires_at.saturating_sub(CHALLENGE_TTL_MS), signed))
}

fn remember(
    caller: Principal,
    id: Hash,
    mut identity: Identity,
    is_new_identity: bool,
    public: ByteBuf,
    ttl_ms: u64,
    now: u64,
) -> Result<IssuedGrant> {
    if let Some(previous) = session(caller) {
        ensure(previous.identity == id, Error::IdempotencyConflict)?;
    }
    let mut write_identity = is_new_identity;
    if !identity.sessions.contains(&caller) {
        ensure(
            identity.sessions.len() < MAX_AUTH_SESSIONS,
            Error::SessionLimitExceeded,
        )?;
        identity.sessions.push(caller);
        write_identity = true;
    }
    let expiration = millis_to_nanos(now.checked_add(ttl_ms).ok_or(Error::Expired)?)?;
    let session = Session {
        identity: id,
        renewed_at: now,
        expiration,
        public: public.clone(),
    };
    if write_identity {
        IDENTITIES.with_borrow_mut(|m| m.insert(*id, Stored(identity)));
    }
    SESSIONS.with_borrow_mut(|m| m.insert(caller.as_slice().to_vec(), Stored(session)));
    Ok(IssuedGrant {
        caller,
        identity: id,
        public,
        renewed_at: now,
        expiration,
    })
}

fn check_admission(
    key: &Hash,
    canister: Principal,
    caller: Principal,
    admission: Option<&AdmissionTicket>,
    now: u64,
) -> Result<()> {
    let ticket = admission.ok_or(Error::Forbidden)?;
    expiry(now, ticket.expires_at, 10 * MINUTE)?;
    verify(
        key,
        account_admission_message(canister, caller, ticket.expires_at).as_slice(),
        ticket.signature.as_slice(),
    )
}

fn registrations_today(cfg: &Config, now: u64) -> u32 {
    if now / DAY > cfg.day {
        0
    } else {
        cfg.registered
    }
}

fn check_registration(
    caller: Principal,
    cfg: &Config,
    limits: &AuthLimits,
    now: u64,
) -> Result<()> {
    ensure(
        !has_registration(caller) && !has_session(caller),
        Error::IdempotencyConflict,
    )?;
    ensure(
        IDENTITIES.with_borrow(|m| m.len()) < limits.max_identities
            && registrations_today(cfg, now) < limits.daily_registrations,
        Error::QuotaExceeded,
    )
}

fn check_interactive_rate(caller: Principal, limits: &AuthLimits, now: u64) -> Result<()> {
    ensure(
        TRANSIENT.with_borrow(|t| can_rate_locked(t, caller, now, limits, Request::CompleteV2)),
        Error::QuotaExceeded,
    )
}

fn preflight_register_v2(caller: Principal, cfg: &Config, now: u64) -> Result<()> {
    let limits = AuthLimits::from(cfg.limits.clone());
    check_interactive_rate(caller, &limits, now)?;
    check_registration(caller, cfg, &limits, now)
}

#[allow(clippy::too_many_arguments)]
fn complete_register(
    caller: Principal,
    canister: Principal,
    public_key: ByteBuf,
    challenge: Hash,
    response: PasskeyResponse,
    admission: Option<AdmissionTicket>,
    now: u64,
    stateless_expires_at: Option<u64>,
) -> Result<IssuedGrant> {
    let mut cfg = config();
    let limits = AuthLimits::from(cfg.limits.clone());
    check_registration(caller, &cfg, &limits, now)?;
    let id = credential_hash(&response.credential_id)?;
    ensure(!has_identity(&id), Error::IdempotencyConflict)?;
    if let Some(key) = cfg.admission_key {
        check_admission(&key, canister, caller, admission.as_ref(), now)?;
    }
    let public = with_android_signers(|signers| {
        verify_registration_with_android(&response, &challenge, signers)
    })?;
    let ttl_ms = delegation_ttl_ms(&cfg);
    let result = remember(
        caller,
        id,
        Identity {
            public: public.into(),
            sessions: vec![],
            logout_nonce: 0,
            logout_at_ms: 0,
        },
        true,
        public_key,
        ttl_ms,
        now,
    )?;
    cfg.registered = registrations_today(&cfg, now) + 1;
    cfg.day = cfg.day.max(now / DAY);
    REGISTRATIONS.with_borrow_mut(|m| m.insert(caller.as_slice().to_vec(), *id));
    save_config(cfg);
    match stateless_expires_at {
        Some(expires_at) => record_used_challenge(challenge, expires_at, now),
        None => remove_pending(caller),
    }
    Ok(result)
}

pub(crate) fn register(
    caller: Principal,
    canister: Principal,
    input: RegisterPasskey,
    now: u64,
) -> Result<IssuedGrant> {
    let p = pending(
        caller,
        &input.challenge,
        AuthAction::Register,
        Request::CompleteV1,
        now,
    )?;
    complete_register(
        caller,
        canister,
        p.public,
        input.challenge,
        input.response,
        input.admission,
        now,
        None,
    )
}

pub(crate) fn register_v2(
    caller: Principal,
    canister: Principal,
    input: RegisterPasskeyV2,
    now: u64,
) -> Result<IssuedGrant> {
    let (_, signed) = verify_stateless(
        caller,
        canister,
        &input.public_key,
        &input.client_nonce,
        input.expires_at,
        &input.challenge,
        AuthAction::Register,
        Request::CompleteV2,
        now,
    )?;
    complete_register(
        caller,
        canister,
        input.public_key,
        signed,
        input.response,
        input.admission,
        now,
        Some(input.expires_at),
    )
}

#[allow(clippy::too_many_arguments)]
fn complete_login(
    caller: Principal,
    public_key: ByteBuf,
    challenge: Hash,
    response: PasskeyResponse,
    now: u64,
    v1_nonce: Option<u64>,
    stateless_times: Option<(u64, u64)>,
) -> Result<IssuedGrant> {
    let id = credential_hash(&response.credential_id)?;
    let identity = identity(&id).ok_or(Error::NotFound)?;
    if let Some(nonce) = v1_nonce {
        ensure(nonce > identity.logout_nonce, Error::AuthRequired)?;
    }
    if let Some((issued_at, _)) = stateless_times {
        ensure(issued_at > identity.logout_at_ms, Error::AuthRequired)?;
    }
    with_android_signers(|signers| {
        verify_assertion_with_android(&response, &challenge, &identity.public, signers)
    })?;
    let ttl_ms = with_config(delegation_ttl_ms);
    let result = remember(caller, id, identity, false, public_key, ttl_ms, now)?;
    match stateless_times {
        Some((_, expires_at)) => record_used_challenge(challenge, expires_at, now),
        None => remove_pending(caller),
    }
    Ok(result)
}

pub(crate) fn login(
    caller: Principal,
    input: AuthenticatePasskey,
    now: u64,
) -> Result<IssuedGrant> {
    let request = login_budget(Request::CompleteV1, &input.response)?;
    let p = pending(caller, &input.challenge, AuthAction::Login, request, now)?;
    complete_login(
        caller,
        p.public,
        input.challenge,
        input.response,
        now,
        Some(p.nonce),
        None,
    )
}

pub(crate) fn login_v2(
    caller: Principal,
    canister: Principal,
    input: AuthenticatePasskeyV2,
    now: u64,
) -> Result<IssuedGrant> {
    let (issued_at, signed) = verify_stateless(
        caller,
        canister,
        &input.public_key,
        &input.client_nonce,
        input.expires_at,
        &input.challenge,
        AuthAction::Login,
        login_budget(Request::CompleteV2, &input.response)?,
        now,
    )?;
    complete_login(
        caller,
        input.public_key,
        signed,
        input.response,
        now,
        None,
        Some((issued_at, input.expires_at)),
    )
}

/// Stable read-only renewal: cooldown and witness expiration live in `TRANSIENT.live_grants`.
pub(crate) fn renew(
    caller: Principal,
    now: u64,
    signature_present: impl FnOnce(&LiveGrant) -> bool,
) -> Result<IssuedGrant> {
    require_device_caller(caller)?;
    let session = session(caller).ok_or(Error::AuthRequired)?;
    let (limits, ttl_ms) =
        with_config(|cfg| (AuthLimits::from(cfg.limits.clone()), delegation_ttl_ms(cfg)));
    let existing = live_grant(caller);
    let restore_only = match existing {
        Some(grant) if now < grant.renewed_at.saturating_add(MINUTE) => {
            ensure(!signature_present(&grant), Error::QuotaExceeded)?;
            Some(grant)
        }
        _ => None,
    };
    rate(caller, now, &limits, Request::Renew)?;
    let (renewed_at, expiration) = match restore_only {
        Some(grant) => (grant.renewed_at, grant.expiration),
        None => (
            now,
            millis_to_nanos(now.checked_add(ttl_ms).ok_or(Error::Expired)?)?,
        ),
    };
    Ok(IssuedGrant {
        caller,
        identity: session.identity,
        public: session.public,
        renewed_at,
        expiration,
    })
}

pub(crate) fn logout(caller: Principal) -> Result<Option<LiveGrant>> {
    require_device_caller(caller)?;
    if let Some(session) = session(caller) {
        let mut identity = identity(&session.identity).ok_or(Error::IntegrityFailed)?;
        identity.sessions.retain(|p| *p != caller);
        IDENTITIES.with_borrow_mut(|m| m.insert(*session.identity, Stored(identity)));
        SESSIONS.with_borrow_mut(|m| m.remove(&caller.as_slice().to_vec()));
    }
    remove_pending(caller);
    Ok(remove_grant(caller))
}

fn complete_logout_all(
    caller: Principal,
    challenge: Hash,
    response: PasskeyResponse,
    now: u64,
    v1_nonce: Option<u64>,
    stateless_times: Option<(u64, u64)>,
) -> Result<Vec<LiveGrant>> {
    let id = credential_hash(&response.credential_id)?;
    let mut identity = identity(&id).ok_or(Error::NotFound)?;
    if let Some(nonce) = v1_nonce {
        ensure(nonce > identity.logout_nonce, Error::AuthRequired)?;
    }
    if let Some((issued_at, _)) = stateless_times {
        ensure(issued_at > identity.logout_at_ms, Error::AuthRequired)?;
    }
    with_android_signers(|signers| {
        verify_assertion_with_android(&response, &challenge, &identity.public, signers)
    })?;
    let mut removed_grants = Vec::new();
    for who in &identity.sessions {
        SESSIONS.with_borrow_mut(|m| m.remove(&who.as_slice().to_vec()));
        remove_pending(*who);
        if let Some(grant) = remove_grant(*who) {
            removed_grants.push(grant);
        }
    }
    identity.sessions.clear();
    // Retire both v1 pending nonces and v2 stateless challenges issued at or before `now`.
    let nonce = current_nonce();
    identity.logout_nonce = identity.logout_nonce.max(nonce);
    identity.logout_at_ms = identity.logout_at_ms.max(now);
    IDENTITIES.with_borrow_mut(|m| m.insert(*id, Stored(identity)));
    persist_nonce();
    match stateless_times {
        Some((_, expires_at)) => record_used_challenge(challenge, expires_at, now),
        None => remove_pending(caller),
    }
    Ok(removed_grants)
}

pub(crate) fn logout_all(
    caller: Principal,
    input: AuthenticatePasskey,
    now: u64,
) -> Result<Vec<LiveGrant>> {
    let request = login_budget(Request::CompleteV1, &input.response)?;
    let p = pending(
        caller,
        &input.challenge,
        AuthAction::LogoutAll,
        request,
        now,
    )?;
    complete_logout_all(
        caller,
        input.challenge,
        input.response,
        now,
        Some(p.nonce),
        None,
    )
}

pub(crate) fn logout_all_v2(
    caller: Principal,
    canister: Principal,
    input: AuthenticatePasskeyV2,
    now: u64,
) -> Result<Vec<LiveGrant>> {
    let (issued_at, signed) = verify_stateless(
        caller,
        canister,
        &input.public_key,
        &input.client_nonce,
        input.expires_at,
        &input.challenge,
        AuthAction::LogoutAll,
        login_budget(Request::CompleteV2, &input.response)?,
        now,
    )?;
    complete_logout_all(
        caller,
        signed,
        input.response,
        now,
        None,
        Some((issued_at, input.expires_at)),
    )
}

/// Zero-allocation deterministic derivation identical to `digest("dmsg/auth-seed/v1", &(salt, id))`.
pub(crate) fn seed_from_salt(salt: &Hash, id: &Hash) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(SEED_CBOR_PREFIX);
    hasher.update(salt.as_slice());
    hasher.update(BSTR32_HEADER);
    hasher.update(id.as_slice());
    Hash::new(hasher.finalize().into())
}

pub(crate) fn seed(cfg: &Config, id: &Hash) -> Result<Hash> {
    let salt = cfg
        .salt
        .ok_or_else(|| Error::Unavailable("auth initialization".into()))?;
    Ok(seed_from_salt(&salt, id))
}

fn decode_bounded_candid<T: candid::CandidType + for<'de> serde::Deserialize<'de>>(
    arg: &[u8],
) -> Option<T> {
    let mut cfg = candid::DecoderConfig::new();
    cfg.set_skipping_quota(10_000);
    candid::decode_one_with_config(arg, &cfg).ok()
}

pub(crate) fn inspect_prepare(caller: Principal, now: u64, arg: &[u8]) -> bool {
    if !is_self_authenticating(caller) {
        return false;
    }
    let (ready, limits) =
        with_config(|cfg| (cfg.salt.is_some(), AuthLimits::from(cfg.limits.clone())));
    if !ready || limits.max_challenges == 0 {
        return false;
    }
    let allowed = TRANSIENT.with_borrow(|t| {
        if !can_rate_locked(t, caller, now, &limits, Request::Unproven) {
            return false;
        }
        let limit = limits.max_challenges as usize;
        t.pending.contains_key(&caller)
            || t.pending.len() < limit
            || t.expirations.first().is_some_and(|&(exp, _)| exp <= now)
    });
    if !allowed {
        return false;
    }
    let Some(req) = decode_bounded_candid::<ChallengeRequest>(arg) else {
        return false;
    };
    fast_public_matches_caller(&req.public_key, caller)
}

/// A login worth consensus: a known credential with a fresh challenge and a
/// valid assertion, or an unknown one within the unproven budget, so that its
/// owner receives `NotFound`.
fn inspect_assertion(
    caller: Principal,
    now: u64,
    limits: &AuthLimits,
    response: &PasskeyResponse,
    signed: &Hash,
    fresh: impl FnOnce(&Identity) -> bool,
) -> bool {
    let Ok(id) = credential_hash(&response.credential_id) else {
        return false;
    };
    match identity(&id) {
        Some(identity) => {
            fresh(&identity)
                && with_android_signers(|signers| {
                    verify_assertion_with_android(response, signed, &identity.public, signers)
                })
                .is_ok()
        }
        None => {
            TRANSIENT.with_borrow(|t| can_rate_locked(t, caller, now, limits, Request::Unproven))
        }
    }
}

/// Whether a registration's admission ticket is valid, where one is needed.
fn inspect_admission(
    canister: Principal,
    caller: Principal,
    admission: Option<&AdmissionTicket>,
    now: u64,
) -> bool {
    with_config(|cfg| cfg.admission_key)
        .is_none_or(|key| check_admission(&key, canister, caller, admission, now).is_ok())
}

pub(crate) fn inspect_complete_v1(
    caller: Principal,
    canister: Principal,
    action: AuthAction,
    now: u64,
    arg: &[u8],
) -> bool {
    if !is_self_authenticating(caller) {
        return false;
    }
    let limits = with_config(|cfg| AuthLimits::from(cfg.limits.clone()));
    let expected = TRANSIENT.with_borrow(|t| {
        let p = t.pending.get(&caller)?;
        if p.challenge.action != action
            || expiry(now, p.challenge.expires_at, CHALLENGE_TTL_MS).is_err()
        {
            return None;
        }
        if !can_rate_locked(t, caller, now, &limits, Request::CompleteV1) {
            return None;
        }
        Some((p.challenge.challenge, p.nonce))
    });
    let Some((expected, nonce)) = expected else {
        return false;
    };
    match action {
        AuthAction::Register => decode_bounded_candid::<RegisterPasskey>(arg).is_some_and(|r| {
            r.challenge == expected
                && inspect_admission(canister, caller, r.admission.as_ref(), now)
        }),
        AuthAction::Login | AuthAction::LogoutAll => {
            decode_bounded_candid::<AuthenticatePasskey>(arg).is_some_and(|a| {
                a.challenge == expected
                    && inspect_assertion(caller, now, &limits, &a.response, &expected, |i| {
                        nonce > i.logout_nonce
                    })
            })
        }
    }
}

pub(crate) fn inspect_register_v2(
    caller: Principal,
    canister: Principal,
    now: u64,
    arg: &[u8],
) -> bool {
    if !is_self_authenticating(caller) {
        return false;
    }
    let Some(salt) = with_config(|cfg| {
        let salt = cfg.salt?;
        preflight_register_v2(caller, cfg, now).ok()?;
        Some(salt)
    }) else {
        return false;
    };
    let Some(input) = decode_bounded_candid::<RegisterPasskeyV2>(arg) else {
        return false;
    };
    if !fast_public_matches_caller(&input.public_key, caller)
        || expiry(now, input.expires_at, CHALLENGE_TTL_MS).is_err()
    {
        return false;
    }
    signed_challenge(
        &salt,
        canister,
        caller,
        &input.public_key,
        AuthAction::Register,
        &input.client_nonce,
        input.expires_at,
        &input.challenge,
    )
    .is_some_and(|signed| !has_used_challenge(&signed))
        && inspect_admission(canister, caller, input.admission.as_ref(), now)
}

pub(crate) fn inspect_auth_v2(
    caller: Principal,
    canister: Principal,
    action: AuthAction,
    now: u64,
    arg: &[u8],
) -> bool {
    if !is_self_authenticating(caller) {
        return false;
    }
    let (salt, limits) = with_config(|cfg| (cfg.salt, AuthLimits::from(cfg.limits.clone())));
    let Some(salt) = salt else {
        return false;
    };
    if !TRANSIENT.with_borrow(|t| can_rate_locked(t, caller, now, &limits, Request::CompleteV2)) {
        return false;
    }
    let Some(input) = decode_bounded_candid::<AuthenticatePasskeyV2>(arg) else {
        return false;
    };
    if !fast_public_matches_caller(&input.public_key, caller)
        || expiry(now, input.expires_at, CHALLENGE_TTL_MS).is_err()
    {
        return false;
    }
    signed_challenge(
        &salt,
        canister,
        caller,
        &input.public_key,
        action,
        &input.client_nonce,
        input.expires_at,
        &input.challenge,
    )
    .is_some_and(|signed| {
        !has_used_challenge(&signed)
            && inspect_assertion(caller, now, &limits, &input.response, &signed, |i| {
                input.expires_at.saturating_sub(CHALLENGE_TTL_MS) > i.logout_at_ms
            })
    })
}

pub(crate) fn inspect_renew(
    caller: Principal,
    now: u64,
    signature_present: impl FnOnce(&LiveGrant) -> bool,
) -> bool {
    if !is_self_authenticating(caller) || !has_session(caller) {
        return false;
    }
    if !renewal_budget_available(caller, now) {
        return false;
    }
    match live_grant(caller) {
        Some(grant) if now < grant.renewed_at.saturating_add(MINUTE) => !signature_present(&grant),
        _ => true,
    }
}

pub(crate) fn renewal_budget_available(caller: Principal, now: u64) -> bool {
    let limits = with_config(|cfg| AuthLimits::from(cfg.limits.clone()));
    TRANSIENT.with_borrow(|t| can_rate_locked(t, caller, now, &limits, Request::Renew))
}

pub(crate) fn inspect_logout(caller: Principal) -> bool {
    is_self_authenticating(caller)
        && (has_session(caller) || TRANSIENT.with_borrow(|t| t.pending.contains_key(&caller)))
}

pub(crate) fn runtime_stats(now: u64, signatures: u64) -> AuthRuntimeStats {
    let bucket = now / MINUTE;
    let (ttl_ms, day_registered) =
        with_config(|cfg| (delegation_ttl_ms(cfg), registrations_today(cfg, now)));
    let (live_grants, rate_callers, minute_requests, minute_preparations, minute_renewals) =
        TRANSIENT.with_borrow(|t| {
            let (callers, reqs, preps) = if bucket > t.minute {
                (0, 0, 0)
            } else {
                (t.callers.len() as u64, t.requests, t.unproven)
            };
            let renewals = if bucket > t.renew_minute {
                0
            } else {
                t.renewals
            };
            (t.live_grants.len() as u64, callers, reqs, preps, renewals)
        });
    AuthRuntimeStats {
        delegation_ttl_ms: ttl_ms,
        signatures,
        live_grants,
        used_challenges: used_challenges_len(),
        rate_callers,
        minute_requests,
        minute_preparations,
        minute_renewals,
        day_registered,
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
