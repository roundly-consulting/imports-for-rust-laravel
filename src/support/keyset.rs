//! Keyset walks (`where id > last`): a guard against a cursor that doesn't move.

use std::fmt::Display;

/// Fails when a page holds a key at or before the walk's cursor `after`: the next page would repeat
/// this one forever. Laravel Rust binds a ULID upper case, so a table holding lower-case ULIDs (PHP's
/// `HasUlids`) compares every row as greater than the cursor.
pub(crate) fn advanced<'a, K: PartialOrd + Display + 'a>(
    table: &str,
    after: Option<&K>,
    keys: impl IntoIterator<Item = &'a K>,
) -> laravel::Result<()> {
    let Some(after) = after else {
        return Ok(());
    };
    if keys.into_iter().any(|key| key <= after) {
        return Err(laravel::Error::msg(format!(
            "Paging [{table}] stopped: the keys did not move past [{after}]. ULID keys must be stored upper case."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::advanced;

    #[test]
    fn a_page_past_the_cursor_passes_and_one_at_or_before_it_fails() {
        assert!(advanced("t", None, &[1_i64]).is_ok());
        assert!(advanced("t", Some(&1_i64), &[2, 3]).is_ok());
        let error = advanced("t", Some(&2_i64), &[2, 3])
            .err()
            .map(|error| error.to_string());
        assert!(error.is_some_and(|message| message.contains("did not move past [2]")));
        assert!(advanced("t", Some(&5_i64), &[1]).is_err());
    }
}
