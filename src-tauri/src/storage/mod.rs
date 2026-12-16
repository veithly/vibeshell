pub mod crypto;
pub mod database;
mod group_editor;
pub mod models;
pub mod sync;
pub mod sync_crypto;

pub use crypto::Crypto;
pub use database::{Database, Group};
pub use group_editor::{
    valid_group_import_color, GroupCard, GroupImportRow, MAX_GROUP_IMPORT_ROWS,
};
pub use models::*;
pub use sync::{
    CloudSyncStorage, ConflictResolution, PendingSyncBatch, PendingSyncUpload, RemoteApplyReport,
    SyncChange, SyncConflict, SyncEntityKind, SYNC_CHANGE_SCHEMA_VERSION,
};
pub use sync_crypto::{
    decrypt_batch, encrypt_batch, EncryptedSyncBatch, SyncBatchContext, SyncCryptoError, VaultKey,
    SYNC_CRYPTO_ALGORITHM, SYNC_CRYPTO_WIRE_VERSION,
};

// Re-export new model types
pub use models::{
    AuthType, CommandHistoryEntry, CommandSnippet, ConnectionKind, DatabaseConnection,
    PluginInstallation, Recording, Server, TunnelConfig, TunnelInfo, TunnelStatus, TunnelType,
};
