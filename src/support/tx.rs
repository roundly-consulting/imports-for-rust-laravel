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
    if let Some(db::sqlx::Error::Database(database)) = error.downcast_ref::<db::sqlx::Error>() {
        if database
            .code()
            .is_some_and(|code| matches!(code.as_ref(), "40001" | "40P01" | "1213" | "1205" | "5" | "6"))
        {
            return true;
        }
        let message = database.message();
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
        .any(|needle| message.contains(needle));
    }
    matches!(
        error.downcast_ref::<db::sqlx::Error>(),
        Some(db::sqlx::Error::PoolTimedOut | db::sqlx::Error::PoolClosed | db::sqlx::Error::Io(_))
    )
}
