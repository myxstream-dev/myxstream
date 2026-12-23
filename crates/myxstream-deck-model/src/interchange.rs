//! External profile layouts expressed as supplied member data.

/// Maximum external profile archive size.
pub const MAX_PROFILE_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum external profile expanded size.
pub const MAX_PROFILE_EXPANDED_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum size of one external profile member.
pub const MAX_PROFILE_MEMBER_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum size of one external profile JSON manifest.
pub const MAX_PROFILE_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum external profile member count.
pub const MAX_PROFILE_MEMBERS: usize = 2_048;
