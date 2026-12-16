//! Transactions that return the package's own error, and the commit's failure taxonomy (PHP
//! `Failures`).

use std::sync::{Arc, Mutex, PoisonError};

use laravel::db;

use crate::error::ImportsError;

/// Runs `work` in a transaction on the default connection (a savepoint inside another one): its
/// `ImportsError` rolls back and comes back as itself.
pub(crate) async fn transaction<T, F, Fut>(work: F) -> Result<T, ImportsError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, ImportsError>>,
{
    let slot: Arc<Mutex<Option<ImportsError>>> = Arc::default();
    let stash = Arc::clone(&slot);
    // Boxed: the framework's transaction future is large enough to trip `large_futures` in
    // every caller.
    let result = Box::pin(db::transaction(async move |_tx| match work().await {
        Ok(value) => Ok(value),
        Err(ImportsError::Framework(error)) => Err(error),
        Err(error) => {
            *stash.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            Err(laravel::Error::msg("imports: rolled back"))
        }
    }))
    .await;
    match result {
        Ok(value) => Ok(value),
        Err(error) => match slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
            Some(own) => Err(own),
            None => Err(ImportsError::Framework(error)),
        },
    }
}

/// Whether a framework error is infrastructure: a lost connection or a concurrency failure
/// (deadlock, serialization, lock wait), which a commit retries instead of failing the row.
pub(crate) fn is_infrastructure(error: &laravel::Error) -> bool {
    if db::is_lost_connection(error) {
        return true;
    }
    let Some(error) = error.downcast_ref::<db::DatabaseError>() else {
        return false;
    };
    if let Some(server) = error.as_server_error() {
        if matches!(
            server.kind,
            db::ErrorKind::Deadlock | db::ErrorKind::SerializationFailure | db::ErrorKind::Busy | db::ErrorKind::Locked
        ) || server
            .code
            .as_deref()
            .is_some_and(|code| matches!(code, "40001" | "40P01" | "1213" | "1205" | "5" | "6"))
            || server.mysql_errno.is_some_and(|errno| matches!(errno, 1205 | 1213))
        {
            return true;
        }
        return [
            "Deadlock found when trying to get lock",
            "deadlock detected",
            "The database file is locked",
            "database is locked",
            "database table is locked",
            "A table in the database is locked",
            "has been chosen as the deadlock victim",
            "Lock wait timeout exceeded; try restarting transaction",
            "WSREP detected deadlock/conflict and aborted the transaction. Try restarting the transaction",
        ]
        .iter()
        .any(|needle| server.message.contains(needle));
    }
    matches!(
        error,
        db::DatabaseError::PoolTimedOut | db::DatabaseError::PoolClosed | db::DatabaseError::Io(_)
    )
}
