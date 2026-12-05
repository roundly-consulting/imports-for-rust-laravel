use crate::config::ImportsConfig;
use crate::enums::TemplateFormat;
use crate::error::ImportsError;
use crate::templates::{self, Template, TemplateSource};

/// An importer's CSV or XLSX template, headers in the requested locale (default: the current one).
#[derive(Debug, Clone, Copy, Default)]
pub struct BuildTemplate;

impl BuildTemplate {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// An unknown (or file) importer, or a failing write.
    pub async fn execute(
        &self,
        importer: &str,
        format: TemplateFormat,
        locale: Option<&str>,
    ) -> Result<Template, ImportsError> {
        let locale = locale.map_or_else(crate::definition::value::current_locale, ToOwned::to_owned);
        let importer = super::registry().await?.rows(importer)?;
        let config = ImportsConfig::current();
        super::blocking(move || {
            let key = importer.key();
            let label = importer.label();
            let fields = importer.fields();
            let source = TemplateSource {
                key: &key,
                label: &label,
                fields: templates::fields(&fields),
                rows: importer.limits().rows,
            };
            templates::build(&source, format, &locale, &config)
        })
        .await
    }
}
