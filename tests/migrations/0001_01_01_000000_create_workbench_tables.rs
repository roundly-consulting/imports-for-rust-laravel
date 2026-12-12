//! The workbench app's tables, as the PHP twin's workbench has them (dates and prices as text).
//! Teams and users (owners, actors) are keyed as the build keys hosts; vendors, assets,
//! invitations, documents, notes and countries (the imported records) as it keys records.

use laravel::db::AnyTransaction;

/// The primary key of a table keyed by the `$axis` cfg.
macro_rules! primary {
    ($axis:ident, $table:expr) => {{
        #[cfg($axis = "bigint")]
        $table.id();
        #[cfg($axis = "uuid")]
        $table.uuid("id").primary();
        #[cfg($axis = "ulid")]
        $table.ulid("id").primary();
    }};
}

/// A key column of the `$axis` cfg's type.
macro_rules! key {
    ($axis:ident, $table:expr, $name:expr) => {{
        #[cfg($axis = "bigint")]
        let column = $table.big_integer($name);
        #[cfg($axis = "uuid")]
        let column = $table.uuid($name);
        #[cfg($axis = "ulid")]
        let column = $table.ulid($name);
        column
    }};
}

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("teams", |table| {
            primary!(user_keys, table);
            table.string("name");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("users", |table| {
            primary!(user_keys, table);
            key!(user_keys, table, "team_id").nullable();
            table.string("name");
            table.string("email").unique();
            table.boolean("is_admin").default("1");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("vendors", |table| {
            primary!(record_keys, table);
            key!(user_keys, table, "team_id");
            table.string("name");
            table.string("vat_id").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("assets", |table| {
            primary!(record_keys, table);
            key!(user_keys, table, "team_id");
            table.string("asset_tag").nullable();
            table.string("serial_number").nullable();
            table.string("name").length(120);
            table.string("status").length(16).default("active");
            table.string("purchased_on").nullable();
            table.string("price").nullable();
            table.boolean("insured").default("0");
            key!(record_keys, table, "vendor_id").nullable();
            key!(user_keys, table, "assignee_id").nullable();
            table.string("notes").nullable();
            table.timestamps();
            table.soft_deletes();
            table.unique(["team_id", "serial_number"]);
        })
        .await?;
    tx.schema()
        .create("invitations", |table| {
            primary!(record_keys, table);
            key!(user_keys, table, "team_id");
            table.string("email");
            table.string("first_name").nullable();
            table.string("last_name").nullable();
            table.string("role").length(16);
            table.string("status").length(16).default("pending");
            table.big_integer("age").nullable();
            table.string("score").nullable();
            table.string("born_on").nullable();
            table.boolean("active").default("0");
            table.timestamp("joined_at").nullable();
            key!(user_keys, table, "invited_by_id").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await?;
    tx.schema()
        .create("documents", |table| {
            primary!(record_keys, table);
            key!(user_keys, table, "team_id");
            table.string("name");
            table.string("path");
            table.big_integer("size");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("notes", |table| {
            primary!(record_keys, table);
            table.string("owner_type");
            key!(user_keys, table, "owner_id");
            table.string("title");
            key!(record_keys, table, "country_id").nullable();
            key!(user_keys, table, "author_id").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("countries", |table| {
            primary!(record_keys, table);
            table.string("code").length(2).unique();
            table.string("name");
            table.timestamps();
        })
        .await?;
    Ok(())
}
