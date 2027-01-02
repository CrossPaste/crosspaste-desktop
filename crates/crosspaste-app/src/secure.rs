//! Port of Kotlin `GeneralSecureStore` (with its `SecureStore` interface, which has no other
//! implementation): this device's key pair and TLS identity plus the trusted peers' crypt public
//! keys and Protocol v4 TLS SPKI pins, which live in the database
//! (`crosspaste_storage::secure::SqlSecureDao`, Kotlin `SecureIO`), with in-memory caches.
//!
//! Not to be confused with [`crate::secure_store`], which loads the identity files from disk at
//! startup.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use zeroize::Zeroizing;

use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::{
    PLUGIN_PSK_LEN, SecureKeyPair, SecureMessageProcessor, SpkiSha256, TlsIdentity,
    derive_plugin_peer_psk,
};
use crosspaste_storage::secure::{
    DEFAULT_MIN_TRANSPORT_VERSION, PeerTransportSecurity, SqlSecureDao,
};

use crate::concurrency::lock;

/// Why [`SecureStore::get_message_processor`] has no processor for a peer. Kotlin throws
/// `ENCRYPT_FAIL` for a missing key; every case here is answered that way.
#[derive(Debug)]
pub enum MessageProcessorError {
    /// The peer is not trusted: no crypt public key is stored for it.
    NotFound,
    Storage(crosspaste_storage::Error),
    /// The stored key does not decode as a P-256 public key.
    InvalidKey(crosspaste_crypto::Error),
}

impl fmt::Display for MessageProcessorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("crypt public key not found"),
            Self::Storage(e) => write!(f, "crypt public key unreadable: {e}"),
            Self::InvalidKey(e) => write!(f, "crypt public key invalid: {e}"),
        }
    }
}

/// Domain-separated PSK material derived for one paired peer and service plugin.
pub struct PluginPeerPsk {
    pub psk: Zeroizing<[u8; PLUGIN_PSK_LEN]>,
    pub key_id: String,
    pub tls_pinned: bool,
}

impl fmt::Debug for PluginPeerPsk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginPeerPsk")
            .field("psk", &"[REDACTED]")
            .field("key_id", &self.key_id)
            .field("tls_pinned", &self.tls_pinned)
            .finish()
    }
}

#[derive(Default)]
struct SecureCache {
    processors: HashMap<String, Arc<SecureMessageProcessor>>,
    crypt_key_peers: HashSet<String>,
    crypt_keys_generation: Option<u64>,
    transport_by_peer: HashMap<String, PeerTransportSecurity>,
    peer_by_spki: HashMap<SpkiSha256, String>,
    transport_loaded: bool,
}

impl SecureCache {
    fn ensure_crypt_keys_loaded(
        &mut self,
        secure_io: &SqlSecureDao,
    ) -> Result<(), crosspaste_storage::Error> {
        let current_gen = secure_io.crypt_key_generation();
        if self.crypt_keys_generation == Some(current_gen) {
            return Ok(());
        }
        let (ids, loaded_gen) = secure_io.list_crypt_public_key_ids_with_generation()?;
        self.crypt_key_peers = ids.into_iter().collect();
        self.crypt_keys_generation = Some(loaded_gen);
        Ok(())
    }

    fn note_crypt_key_inserted(&mut self, app_instance_id: &str, secure_io: &SqlSecureDao) {
        if let Some(prev_gen) = self.crypt_keys_generation {
            let next_gen = secure_io.crypt_key_generation();
            if next_gen == prev_gen.wrapping_add(1) {
                self.crypt_key_peers.insert(app_instance_id.to_owned());
                self.crypt_keys_generation = Some(next_gen);
            } else {
                self.invalidate_crypt_keys();
            }
        }
    }

    fn note_crypt_key_removed(&mut self, app_instance_id: &str, secure_io: &SqlSecureDao) {
        if let Some(prev_gen) = self.crypt_keys_generation {
            let next_gen = secure_io.crypt_key_generation();
            if next_gen == prev_gen.wrapping_add(1) {
                self.crypt_key_peers.remove(app_instance_id);
                self.crypt_keys_generation = Some(next_gen);
            } else {
                self.invalidate_crypt_keys();
            }
        }
    }

    fn invalidate_crypt_keys(&mut self) {
        self.crypt_key_peers.clear();
        self.crypt_keys_generation = None;
    }

    fn ensure_transport_loaded(
        &mut self,
        secure_io: &SqlSecureDao,
    ) -> Result<(), crosspaste_storage::Error> {
        if self.transport_loaded {
            return Ok(());
        }
        let rows = secure_io.list_peer_transport_securities()?;
        let mut transport_by_peer = HashMap::with_capacity(rows.len());
        let mut peer_by_spki = HashMap::with_capacity(rows.len());
        for row in rows {
            if let Some(spki) = row.pinned_spki_sha256 {
                peer_by_spki.insert(spki, row.app_instance_id.clone());
            }
            transport_by_peer.insert(row.app_instance_id.clone(), row);
        }
        self.transport_by_peer = transport_by_peer;
        self.peer_by_spki = peer_by_spki;
        self.transport_loaded = true;
        Ok(())
    }

    fn upsert_transport_if_loaded(&mut self, entry: PeerTransportSecurity) {
        if !self.transport_loaded {
            return;
        }
        let peer_id = entry.app_instance_id.clone();
        let new_spki = entry.pinned_spki_sha256;
        if let Some(previous) = self.transport_by_peer.insert(peer_id.clone(), entry)
            && let Some(old_spki) = previous.pinned_spki_sha256
            && self
                .peer_by_spki
                .get(&old_spki)
                .is_some_and(|p| p == &peer_id)
        {
            self.peer_by_spki.remove(&old_spki);
        }
        if let Some(spki) = new_spki {
            self.peer_by_spki.insert(spki, peer_id);
        }
    }

    fn remove_transport_if_loaded(&mut self, app_instance_id: &str) {
        if !self.transport_loaded {
            return;
        }
        if let Some(previous) = self.transport_by_peer.remove(app_instance_id)
            && let Some(old_spki) = previous.pinned_spki_sha256
            && self
                .peer_by_spki
                .get(&old_spki)
                .is_some_and(|p| p == app_instance_id)
        {
            self.peer_by_spki.remove(&old_spki);
        }
    }

    fn invalidate_transport(&mut self) {
        self.transport_by_peer.clear();
        self.peer_by_spki.clear();
        self.transport_loaded = false;
    }
}

pub struct SecureStore {
    secure_key_pair: Arc<SecureKeyPair>,
    tls_identity: Arc<TlsIdentity>,
    secure_io: Arc<SqlSecureDao>,
    /// Monotonically incremented on every peer TLS pin or deletion so outbound TLS client pools
    /// can detect pin invalidations cheaply.
    transport_revision: AtomicU64,
    /// Watch broadcast mirroring [`Self::transport_revision`] so presentation services can react
    /// immediately when a peer completes Protocol v4 TLS bootstrap or unpairs.
    transport_revision_tx: watch::Sender<u64>,
    /// Kotlin keeps a concurrent map plus a striped per-peer mutex; one lock held across the
    /// key/pin read and cache update gives the same guarantee: neither message processors nor
    /// the bidirectional `appInstanceId <-> SpkiSha256` cache can drift out of sync with SQLite.
    cache: Mutex<SecureCache>,
}

impl SecureStore {
    pub fn with_tls_identity(
        secure_key_pair: Arc<SecureKeyPair>,
        tls_identity: Arc<TlsIdentity>,
        secure_io: Arc<SqlSecureDao>,
    ) -> Self {
        let (transport_revision_tx, _) = watch::channel(0u64);
        Self {
            secure_key_pair,
            tls_identity,
            secure_io,
            transport_revision: AtomicU64::new(0),
            transport_revision_tx,
            cache: Mutex::default(),
        }
    }

    pub fn secure_key_pair(&self) -> &Arc<SecureKeyPair> {
        &self.secure_key_pair
    }

    pub fn tls_identity(&self) -> &Arc<TlsIdentity> {
        &self.tls_identity
    }

    pub fn transport_revision(&self) -> u64 {
        self.transport_revision.load(Ordering::Acquire)
    }

    pub fn subscribe_transport_revision(&self) -> watch::Receiver<u64> {
        self.transport_revision_tx.subscribe()
    }

    fn bump_transport_revision(&self) {
        let next = self.transport_revision.fetch_add(1, Ordering::Release) + 1;
        let _ = self.transport_revision_tx.send(next);
    }

    pub fn save_crypt_public_key(
        &self,
        app_instance_id: &str,
        crypt_public_key: &[u8],
    ) -> Result<(), crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.processors.remove(app_instance_id);
        if let Err(err) = self
            .secure_io
            .save_crypt_public_key(app_instance_id, crypt_public_key)
        {
            cache.invalidate_crypt_keys();
            return Err(err);
        }
        cache.note_crypt_key_inserted(app_instance_id, &self.secure_io);
        Ok(())
    }

    /// Atomically persists both the peer's crypt public key and its Protocol v4 TLS SPKI pin /
    /// anti-downgrade ratchet, refreshing in-memory caches and bumping `transport_revision`.
    pub fn save_crypt_public_key_with_tls_pin(
        &self,
        app_instance_id: &str,
        crypt_public_key: &[u8],
        spki_sha256: &SpkiSha256,
        min_transport_version: i32,
    ) -> Result<PeerTransportSecurity, crosspaste_storage::Error> {
        let updated_at = now_epoch_millis();
        let mut cache = lock(&self.cache);
        let saved = match self.secure_io.save_crypt_public_key_with_tls_pin(
            app_instance_id,
            crypt_public_key,
            spki_sha256,
            min_transport_version,
            updated_at,
        ) {
            Ok(saved) => saved,
            Err(err) => {
                cache.invalidate_crypt_keys();
                cache.invalidate_transport();
                return Err(err);
            }
        };
        cache.processors.remove(app_instance_id);
        cache.note_crypt_key_inserted(app_instance_id, &self.secure_io);
        cache.upsert_transport_if_loaded(saved.clone());
        self.bump_transport_revision();
        Ok(saved)
    }

    pub fn exist_crypt_public_key(
        &self,
        app_instance_id: &str,
    ) -> Result<bool, crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.ensure_crypt_keys_loaded(&self.secure_io)?;
        Ok(cache.crypt_key_peers.contains(app_instance_id))
    }

    pub fn delete_crypt_public_key(
        &self,
        app_instance_id: &str,
    ) -> Result<(), crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.processors.remove(app_instance_id);
        if let Err(err) = self.secure_io.delete_crypt_public_key(app_instance_id) {
            cache.invalidate_crypt_keys();
            cache.invalidate_transport();
            return Err(err);
        }
        cache.note_crypt_key_removed(app_instance_id, &self.secure_io);
        cache.remove_transport_if_loaded(app_instance_id);
        self.bump_transport_revision();
        Ok(())
    }

    pub fn save_peer_tls_pin(
        &self,
        app_instance_id: &str,
        spki_sha256: &SpkiSha256,
        min_transport_version: i32,
    ) -> Result<PeerTransportSecurity, crosspaste_storage::Error> {
        let updated_at = now_epoch_millis();
        let mut cache = lock(&self.cache);
        let saved = self.secure_io.save_peer_tls_pin(
            app_instance_id,
            spki_sha256,
            min_transport_version,
            updated_at,
        )?;
        cache.upsert_transport_if_loaded(saved.clone());
        self.bump_transport_revision();
        Ok(saved)
    }

    pub fn get_peer_transport_security(
        &self,
        app_instance_id: &str,
    ) -> Result<Option<PeerTransportSecurity>, crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.ensure_transport_loaded(&self.secure_io)?;
        Ok(cache.transport_by_peer.get(app_instance_id).cloned())
    }

    pub fn peer_min_transport_version(
        &self,
        app_instance_id: &str,
    ) -> Result<i32, crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.ensure_transport_loaded(&self.secure_io)?;
        Ok(cache
            .transport_by_peer
            .get(app_instance_id)
            .map_or(DEFAULT_MIN_TRANSPORT_VERSION, |entry| {
                entry.min_transport_version
            }))
    }

    pub fn find_peer_by_spki_sha256(
        &self,
        spki_sha256: &SpkiSha256,
    ) -> Result<Option<String>, crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.ensure_transport_loaded(&self.secure_io)?;
        Ok(cache.peer_by_spki.get(spki_sha256).cloned())
    }

    #[allow(dead_code)] // Consumed by upcoming Protocol v4 unpair/reset handling (Steps 4-6).
    pub fn delete_peer_transport_security(
        &self,
        app_instance_id: &str,
    ) -> Result<(), crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        if let Err(err) = self
            .secure_io
            .delete_peer_transport_security(app_instance_id)
        {
            cache.invalidate_transport();
            return Err(err);
        }
        cache.remove_transport_if_loaded(app_instance_id);
        self.bump_transport_revision();
        Ok(())
    }

    /// Pre-loads both the trusted peer key-ID set and peer transport security caches so async
    /// HTTP/TLS/WebSocket request paths never cold-hit SQLite on Tokio worker threads.
    pub fn warm_caches(&self) -> Result<(), crosspaste_storage::Error> {
        let mut cache = lock(&self.cache);
        cache.ensure_crypt_keys_loaded(&self.secure_io)?;
        cache.ensure_transport_loaded(&self.secure_io)?;
        Ok(())
    }

    /// The processor that encrypts for and decrypts from a trusted peer, built once per key.
    pub fn get_message_processor(
        &self,
        app_instance_id: &str,
    ) -> Result<Arc<SecureMessageProcessor>, MessageProcessorError> {
        let mut cache = lock(&self.cache);
        if let Some(processor) = cache.processors.get(app_instance_id) {
            return Ok(processor.clone());
        }
        cache
            .ensure_crypt_keys_loaded(&self.secure_io)
            .map_err(MessageProcessorError::Storage)?;
        if !cache.crypt_key_peers.contains(app_instance_id) {
            return Err(MessageProcessorError::NotFound);
        }
        let serialized = self
            .secure_io
            .serialized_public_key(app_instance_id)
            .map_err(MessageProcessorError::Storage)?
            .ok_or(MessageProcessorError::NotFound)?;
        let crypt_public_key =
            decode_public_key(&serialized).map_err(MessageProcessorError::InvalidKey)?;
        let processor = Arc::new(SecureMessageProcessor::new(
            &self.secure_key_pair.crypt.secret,
            &crypt_public_key,
        ));
        cache
            .processors
            .insert(app_instance_id.to_owned(), processor.clone());
        Ok(processor)
    }

    /// Derives a domain-separated 32-byte PSK for `(plugin_id, context)` with a paired peer.
    ///
    /// Derived PSKs are intentionally never cached so unpairing immediately revokes future
    /// derivations.
    pub fn derive_plugin_peer_psk(
        &self,
        plugin_id: &str,
        local_app_instance_id: &str,
        peer_app_instance_id: &str,
        context: &str,
    ) -> Result<PluginPeerPsk, MessageProcessorError> {
        let serialized = self
            .secure_io
            .serialized_public_key(peer_app_instance_id)
            .map_err(MessageProcessorError::Storage)?
            .ok_or(MessageProcessorError::NotFound)?;
        let peer_public_key =
            decode_public_key(&serialized).map_err(MessageProcessorError::InvalidKey)?;
        let tls_pinned = self
            .get_peer_transport_security(peer_app_instance_id)
            .map_err(MessageProcessorError::Storage)?
            .is_some_and(|entry| entry.pinned_spki_sha256.is_some());
        let material = derive_plugin_peer_psk(
            &self.secure_key_pair.crypt.secret,
            &peer_public_key,
            plugin_id,
            local_app_instance_id,
            peer_app_instance_id,
            context,
        );
        Ok(PluginPeerPsk {
            psk: material.psk,
            key_id: material.key_id,
            tls_pinned,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl SecureStore {
    /// Convenience constructor for tests that do not need a specific persisted TLS identity.
    pub fn new(secure_key_pair: Arc<SecureKeyPair>, secure_io: Arc<SqlSecureDao>) -> Self {
        Self::with_tls_identity(
            secure_key_pair,
            Arc::new(TlsIdentity::generate()),
            secure_io,
        )
    }

    /// A store with a new key pair and TLS identity over an in-memory database.
    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        let database = crosspaste_storage::Database::open_in_memory().unwrap();
        Self::new(
            Arc::new(SecureKeyPair::generate()),
            Arc::new(SqlSecureDao::new(Arc::new(database))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER: &str = "peer";

    fn store() -> SecureStore {
        SecureStore::in_memory()
    }

    /// A peer's view: what it decrypts with the processor built from this store's key.
    fn peer_processor(store: &SecureStore, peer: &SecureKeyPair) -> SecureMessageProcessor {
        SecureMessageProcessor::new(&peer.crypt.secret, &store.secure_key_pair().crypt.public)
    }

    #[test]
    fn processor_talks_to_the_trusted_peer() {
        let store = store();
        let peer = SecureKeyPair::generate();
        store
            .save_crypt_public_key(PEER, &peer.crypt_public_key_bytes())
            .unwrap();

        let processor = store.get_message_processor(PEER).unwrap();
        let encrypted = processor.encrypt(b"hello");
        assert_eq!(
            peer_processor(&store, &peer).decrypt(&encrypted).unwrap(),
            b"hello"
        );
        assert!(Arc::ptr_eq(
            &processor,
            &store.get_message_processor(PEER).unwrap()
        ));
    }

    #[test]
    fn unknown_or_broken_keys_have_no_processor() {
        let store = store();
        assert!(matches!(
            store.get_message_processor(PEER),
            Err(MessageProcessorError::NotFound)
        ));
        store.save_crypt_public_key(PEER, b"not a key").unwrap();
        assert!(matches!(
            store.get_message_processor(PEER),
            Err(MessageProcessorError::InvalidKey(_))
        ));
    }

    /// Kotlin `GeneralSecureStoreTest`: re-pairing or forgetting a peer drops its cached
    /// processor.
    #[test]
    fn saving_or_deleting_a_key_drops_the_cached_processor() {
        let store = store();
        let first = SecureKeyPair::generate();
        store
            .save_crypt_public_key(PEER, &first.crypt_public_key_bytes())
            .unwrap();
        let cached = store.get_message_processor(PEER).unwrap();

        let second = SecureKeyPair::generate();
        store
            .save_crypt_public_key(PEER, &second.crypt_public_key_bytes())
            .unwrap();
        let rebuilt = store.get_message_processor(PEER).unwrap();
        assert!(!Arc::ptr_eq(&cached, &rebuilt));
        let encrypted = rebuilt.encrypt(b"x");
        assert!(peer_processor(&store, &second).decrypt(&encrypted).is_ok());

        store.delete_crypt_public_key(PEER).unwrap();
        assert!(matches!(
            store.get_message_processor(PEER),
            Err(MessageProcessorError::NotFound)
        ));
    }

    #[test]
    fn with_tls_identity_exposes_configured_identity() {
        let database = crosspaste_storage::Database::open_in_memory().unwrap();
        let tls_identity = Arc::new(TlsIdentity::generate());
        let store = SecureStore::with_tls_identity(
            Arc::new(SecureKeyPair::generate()),
            tls_identity.clone(),
            Arc::new(SqlSecureDao::new(Arc::new(database))),
        );
        assert!(Arc::ptr_eq(store.tls_identity(), &tls_identity));
        assert_eq!(
            store.tls_identity().spki_sha256(),
            tls_identity.spki_sha256()
        );
    }

    #[test]
    fn tls_pin_cache_hydrates_from_database_and_supports_bidirectional_lookup() {
        let database = Arc::new(crosspaste_storage::Database::open_in_memory().unwrap());
        let dao = Arc::new(SqlSecureDao::new(database));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let spki = [0x11u8; 32];

        // Write before the cache has ever been loaded.
        let first_store = SecureStore::new(key_pair.clone(), dao.clone());
        assert_eq!(first_store.transport_revision(), 0);
        let saved = first_store.save_peer_tls_pin(PEER, &spki, 4).unwrap();
        assert_eq!(saved.app_instance_id, PEER);
        assert_eq!(saved.pinned_spki_sha256, Some(spki));
        assert_eq!(saved.min_transport_version, 4);
        assert_eq!(first_store.transport_revision(), 1);

        // Fresh SecureStore hydrates from SQLite on first read.
        let restarted = SecureStore::new(key_pair, dao);
        assert_eq!(
            restarted.get_peer_transport_security(PEER).unwrap(),
            Some(saved)
        );
        assert_eq!(restarted.peer_min_transport_version(PEER).unwrap(), 4);
        assert_eq!(
            restarted.peer_min_transport_version("unknown").unwrap(),
            DEFAULT_MIN_TRANSPORT_VERSION
        );
        assert_eq!(
            restarted.find_peer_by_spki_sha256(&spki).unwrap(),
            Some(PEER.to_owned())
        );
    }

    #[test]
    fn updating_peer_spki_releases_old_reverse_mapping_and_preserves_ratchet() {
        let store = store();
        let spki_a = [0x22u8; 32];
        let spki_b = [0x33u8; 32];

        // Prime cache first so subsequent writes exercise the loaded-cache update path.
        assert_eq!(store.get_peer_transport_security(PEER).unwrap(), None);

        store.save_peer_tls_pin(PEER, &spki_a, 4).unwrap();
        assert_eq!(
            store.find_peer_by_spki_sha256(&spki_a).unwrap(),
            Some(PEER.to_owned())
        );

        let updated = store.save_peer_tls_pin(PEER, &spki_b, 3).unwrap();
        assert_eq!(updated.pinned_spki_sha256, Some(spki_b));
        assert_eq!(updated.min_transport_version, 4);
        assert_eq!(store.peer_min_transport_version(PEER).unwrap(), 4);
        assert_eq!(store.find_peer_by_spki_sha256(&spki_a).unwrap(), None);
        assert_eq!(
            store.find_peer_by_spki_sha256(&spki_b).unwrap(),
            Some(PEER.to_owned())
        );
        assert_eq!(store.transport_revision(), 2);
    }

    #[test]
    fn duplicate_spki_rejection_keeps_cache_and_revision_intact() {
        let store = store();
        let spki = [0x44u8; 32];
        // Prime cache.
        assert_eq!(store.find_peer_by_spki_sha256(&spki).unwrap(), None);

        store.save_peer_tls_pin("peer-a", &spki, 4).unwrap();
        let rev_before = store.transport_revision();

        assert!(store.save_peer_tls_pin("peer-b", &spki, 4).is_err());
        assert_eq!(store.transport_revision(), rev_before);
        assert_eq!(
            store.find_peer_by_spki_sha256(&spki).unwrap(),
            Some("peer-a".to_owned())
        );
        assert_eq!(store.get_peer_transport_security("peer-b").unwrap(), None);
    }

    #[test]
    fn deleting_crypt_public_key_or_transport_security_evicts_pin_and_bumps_revision() {
        let store = store();
        let peer_keys = SecureKeyPair::generate();
        let spki = [0x55u8; 32];
        let rev_rx = store.subscribe_transport_revision();
        assert_eq!(*rev_rx.borrow(), 0);

        store
            .save_crypt_public_key(PEER, &peer_keys.crypt_public_key_bytes())
            .unwrap();
        store.save_peer_tls_pin(PEER, &spki, 4).unwrap();
        assert_eq!(*rev_rx.borrow(), store.transport_revision());
        // Hydrate cache.
        assert_eq!(
            store.find_peer_by_spki_sha256(&spki).unwrap(),
            Some(PEER.to_owned())
        );
        let rev_after_pin = store.transport_revision();

        // Deleting the crypt key atomically clears the TLS pin and ratchet too.
        store.delete_crypt_public_key(PEER).unwrap();
        assert_eq!(store.transport_revision(), rev_after_pin + 1);
        assert_eq!(*rev_rx.borrow(), rev_after_pin + 1);
        assert_eq!(store.get_peer_transport_security(PEER).unwrap(), None);
        assert_eq!(store.find_peer_by_spki_sha256(&spki).unwrap(), None);
        assert_eq!(
            store.peer_min_transport_version(PEER).unwrap(),
            DEFAULT_MIN_TRANSPORT_VERSION
        );

        // Standalone delete_peer_transport_security also clears forward/reverse caches.
        store.save_peer_tls_pin(PEER, &spki, 4).unwrap();
        let rev_after_repin = store.transport_revision();
        store.delete_peer_transport_security(PEER).unwrap();
        assert_eq!(store.transport_revision(), rev_after_repin + 1);
        assert_eq!(store.get_peer_transport_security(PEER).unwrap(), None);
        assert_eq!(store.find_peer_by_spki_sha256(&spki).unwrap(), None);
    }

    #[test]
    fn exist_crypt_public_key_cache_hydrates_updates_and_evicts() {
        let database = Arc::new(crosspaste_storage::Database::open_in_memory().unwrap());
        let dao = Arc::new(SqlSecureDao::new(database));
        let key_pair = Arc::new(SecureKeyPair::generate());
        let peer_a = SecureKeyPair::generate();
        let peer_b = SecureKeyPair::generate();

        // Seed peer-a before creating a fresh SecureStore so first lookup hydrates from SQLite.
        let initial = SecureStore::new(key_pair.clone(), dao.clone());
        initial
            .save_crypt_public_key("peer-a", &peer_a.crypt_public_key_bytes())
            .unwrap();

        let store = SecureStore::new(key_pair, dao);
        assert!(store.exist_crypt_public_key("peer-a").unwrap());
        assert!(!store.exist_crypt_public_key("peer-b").unwrap());
        assert!(!store.exist_crypt_public_key("spoofed-peer").unwrap());

        // Loaded cache updates on both plain save and save-with-TLS-pin, and evicts on delete.
        store
            .save_crypt_public_key_with_tls_pin(
                "peer-b",
                &peer_b.crypt_public_key_bytes(),
                &[0x77; 32],
                4,
            )
            .unwrap();
        assert!(store.exist_crypt_public_key("peer-b").unwrap());

        store.delete_crypt_public_key("peer-a").unwrap();
        assert!(!store.exist_crypt_public_key("peer-a").unwrap());
        assert!(store.exist_crypt_public_key("peer-b").unwrap());
    }

    #[test]
    fn derive_plugin_peer_psk_is_symmetric_tracks_tls_pin_and_revokes_on_unpair() {
        let store_a = store();
        let store_b = store();

        let id_a = "device-a";
        let id_b = "device-b";

        store_a
            .save_crypt_public_key_with_tls_pin(
                id_b,
                &store_b.secure_key_pair().crypt_public_key_bytes(),
                &[0xAA; 32],
                4,
            )
            .unwrap();
        store_b
            .save_crypt_public_key(id_a, &store_a.secure_key_pair().crypt_public_key_bytes())
            .unwrap();

        let from_a = store_a
            .derive_plugin_peer_psk("com.crosspaste.mouse", id_a, id_b, "default")
            .unwrap();
        let from_b = store_b
            .derive_plugin_peer_psk("com.crosspaste.mouse", id_b, id_a, "default")
            .unwrap();

        assert_eq!(*from_a.psk, *from_b.psk);
        assert_eq!(from_a.key_id, from_b.key_id);
        assert!(from_a.tls_pinned);
        assert!(!from_b.tls_pinned);
        assert!(format!("{from_a:?}").contains("[REDACTED]"));

        // Unpairing immediately revokes future derivations.
        store_a.delete_crypt_public_key(id_b).unwrap();
        assert!(matches!(
            store_a.derive_plugin_peer_psk("com.crosspaste.mouse", id_a, id_b, "default"),
            Err(MessageProcessorError::NotFound)
        ));
    }

    #[test]
    fn get_message_processor_rejects_unknown_peer_from_cache_without_touching_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            crosspaste_storage::Database::open_with_read_pool_size(&dir.path().join("test.db"), 1)
                .unwrap(),
        );
        let dao = Arc::new(SqlSecureDao::new(db.clone()));
        let store = SecureStore::new(Arc::new(SecureKeyPair::generate()), dao);
        let peer_a = SecureKeyPair::generate();
        store
            .save_crypt_public_key("peer-a", &peer_a.crypt_public_key_bytes())
            .unwrap();
        store.warm_caches().unwrap();

        // Exhaust the single read-only pool slot: any SQLite read would deadlock this thread.
        let _pinned_reader = db.read_connection().unwrap();
        assert!(matches!(
            store.get_message_processor("unknown-spoofed-peer"),
            Err(MessageProcessorError::NotFound)
        ));
        assert!(matches!(
            store.exist_crypt_public_key("unknown-spoofed-peer"),
            Ok(false)
        ));
    }
}
