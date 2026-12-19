use std::time::{SystemTime, UNIX_EPOCH};

/// Unix seconds. Hosts still pass `now` into domain APIs; this is the shared clock type.
pub type UnixSeconds = i64;

/// Current Unix time in seconds. Domain writes continue to take an explicit timestamp.
pub fn unix_now() -> UnixSeconds {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as UnixSeconds)
        .unwrap_or(0)
}
