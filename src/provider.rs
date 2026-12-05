//! The service provider: config, translations, the API, the importers, migrations, commands and
//! (opt-in) the JSON API routes.

use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::embed::Embedded;
use laravel::foundation::ServiceProvider;
use laravel::routing::Router;
use package_toolkit_for_rust_laravel::translation;

use crate::definition::{FileImporter, Importer};
use crate::http::ApiUser;
use crate::registry::{Definition, Registry};
use crate::scoping::{ExplicitOwnerScope, OwnerScope};
use crate::{ImportsApi, ImportsConfig, ImportsManager, NAMESPACE};

static LANG: Embedded = laravel::embed!("resources/lang");

laravel::db::migrations!(fn migrations = "database/migrations");

/// Registers the package. Importers are registered on it (the PHP twin's `imports.importers`):
///
/// ```ignore
/// providers.add(ImportsServiceProvider::default().importer(AssetImporter).api::<User>());
/// ```
///
/// Saved mappings live in options-for-rust-laravel: register `OptionsServiceProvider` too.
#[derive(Clone, Default)]
pub struct ImportsServiceProvider {
    definitions: Vec<Definition>,
    api: Option<fn(&mut Router)>,
}

impl fmt::Debug for ImportsServiceProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ImportsServiceProvider")
            .field("importers", &self.definitions.len())
            .field("api", &self.api.is_some())
            .finish()
    }
}

impl ImportsServiceProvider {
    /// Registers an importer of sheet rows.
    #[must_use]
    pub fn importer(mut self, importer: impl Importer + 'static) -> Self {
        self.definitions.push(Definition::Rows(Arc::new(importer)));
        self
    }

    /// Registers an importer of files.
    #[must_use]
    pub fn file_importer(mut self, importer: impl FileImporter + 'static) -> Self {
        self.definitions.push(Definition::Files(Arc::new(importer)));
        self
    }

    /// Serves the JSON API to users of type `U` when `IMPORTS_ROUTES=on`, under
    /// `IMPORTS_ROUTES_PREFIX`. To mount the routes yourself (inside your own middleware), use
    /// [`http::routes`](crate::http::routes) instead.
    #[must_use]
    pub fn api<U: ApiUser>(mut self) -> Self {
        self.api = Some(crate::http::routes::<U>);
        self
    }
}

impl ServiceProvider for ImportsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        package_toolkit_for_rust_laravel::configure(config, env);
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        translation::register(NAMESPACE, &LANG);
        package_toolkit_for_rust_laravel::reference::register_default(app);
        let registry = Registry::default();
        for definition in &self.definitions {
            registry.register(definition.clone());
        }
        app.instance(registry);
        app.instance_as(Arc::new(ExplicitOwnerScope) as Arc<dyn OwnerScope>);
        app.instance_as(Arc::new(ImportsManager) as Arc<dyn ImportsApi>);
        let config = app.config().section::<ImportsConfig>().clone();
        if config.run_migrations {
            app.migrations().add(migrations());
        }
        if let Some(routes) = self.api
            && config.routes_enabled()
        {
            let prefix = format!("/{}", config.routes_prefix().trim_matches('/'));
            app.routing().routes(move |route| {
                route.prefix(&prefix).group(routes);
            });
        }
    }

    fn boot(&self, app: &Container) -> impl Future<Output = laravel::Result<()>> + Send {
        let checked = app
            .config()
            .section::<ImportsConfig>()
            .validate()
            .map_err(laravel::Error::from);
        std::future::ready(checked)
    }
}
