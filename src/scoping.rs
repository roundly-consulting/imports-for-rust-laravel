//! Keeping every host read and write inside the import's owner.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use laravel::db::{Builder, Condition, col};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::definition::target::{bind_owner_key, key_is};
use crate::definition::{ImportTarget, Ownership, Record};
use crate::error::ImportsError;

/// Keeps host reads inside the owner. The default, [`ExplicitOwnerScope`], applies the rule as
/// declared. A multi-tenant host binds its own (`app.instance_as(Arc::new(Tenants) as Arc<dyn OwnerScope>)`)
/// to run the background work inside the owner's tenant context.
#[async_trait]
pub trait OwnerScope: Send + Sync {
    /// Runs `work` inside the owner's ambient context. Every background entry point of the
    /// pipeline runs its body through here.
    async fn run(&self, _owner: &ModelRef, work: BoxFuture<'_, Result<(), ImportsError>>) -> Result<(), ImportsError> {
        work.await
    }

    /// The condition that keeps a query on `target` inside `owner`; `None` for a global rule.
    ///
    /// # Errors
    ///
    /// [`ImportsError::Unscoped`] when the rule can't constrain the query.
    fn constrain(
        &self,
        target: &ImportTarget,
        owner: &ModelRef,
        rule: &Ownership,
    ) -> Result<Option<Condition>, ImportsError>;

    /// Whether `record` is inside `owner`: checked after every create and update.
    async fn owns(
        &self,
        target: &ImportTarget,
        record: &Record,
        owner: &ModelRef,
        rule: &Ownership,
    ) -> Result<bool, ImportsError>;
}

/// The default scope: the rule as declared, no ambient context.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExplicitOwnerScope;

#[async_trait]
impl OwnerScope for ExplicitOwnerScope {
    fn constrain(
        &self,
        target: &ImportTarget,
        owner: &ModelRef,
        rule: &Ownership,
    ) -> Result<Option<Condition>, ImportsError> {
        if let Some(column) = rule.owner_column() {
            return Ok(Some(col(column).eq(bind_owner_key(&owner.id))));
        }
        if rule.kind() == "morph" {
            let name = rule.name().unwrap_or_default();
            return Ok(Some(
                col(format!("{name}_type")).eq(owner.kind.clone())
                    & col(format!("{name}_id")).eq(bind_owner_key(&owner.id)),
            ));
        }
        if let Some(condition) = rule.condition() {
            return Ok(Some(condition(owner)));
        }
        if rule.is_global() {
            return Ok(None);
        }
        Err(ImportsError::Unscoped {
            importer: "?".to_owned(),
            model: target.morph.clone(),
            why: format!("the rule is {}", rule.describe()),
        })
    }

    async fn owns(
        &self,
        target: &ImportTarget,
        record: &Record,
        owner: &ModelRef,
        rule: &Ownership,
    ) -> Result<bool, ImportsError> {
        if let Some(column) = rule.owner_column() {
            return Ok(same(record.text(&column), &owner.id.to_string()));
        }
        match rule.kind() {
            "morph" => {
                let name = rule.name().unwrap_or_default();
                Ok(
                    record.text(&format!("{name}_type")).as_deref() == Some(owner.kind.as_str())
                        && same(record.text(&format!("{name}_id")), &owner.id.to_string()),
                )
            }
            "using" => {
                let Some(condition) = rule.condition() else {
                    return Ok(false);
                };
                Ok(target
                    .query()
                    .filter(key_is(&target.key, &record.key()))
                    .filter(condition(owner))
                    .exists()
                    .await?)
            }
            "global" => Ok(true),
            _ => Ok(false),
        }
    }
}

fn same(value: Option<String>, key: &str) -> bool {
    value.is_some_and(|value| value == key)
}

/// The owner-scoped query on `target` (soft-deleted rows only when `with_trashed`).
pub(crate) fn scoped(
    scope: &Arc<dyn OwnerScope>,
    target: &ImportTarget,
    owner: &ModelRef,
    rule: &Ownership,
    with_trashed: bool,
) -> Result<Builder, ImportsError> {
    if rule.is_inherit() {
        return Err(ImportsError::Unscoped {
            importer: "?".to_owned(),
            model: target.morph.clone(),
            why: "an inherited rule was never resolved".to_owned(),
        });
    }
    let mut query = target.query();
    if !with_trashed && let Some(column) = &target.deleted_at {
        query = query.filter(col(column.as_str()).is_null());
    }
    // One condition, so an `|` inside the owner's rule never regroups the caller's own filters.
    Ok(match scope.constrain(target, owner, rule)? {
        Some(condition) => query.filter(condition),
        None => query,
    })
}
