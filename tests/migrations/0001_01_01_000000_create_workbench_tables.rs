//! The workbench app's tables, as the PHP twin's workbench has them (dates and prices as text).

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("teams", |table| {
            table.id();
            table.string("name");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("users", |table| {
            table.id();
            table.big_integer("team_id").nullable();
            table.string("name");
            table.string("email").unique();
            table.boolean("is_admin").default("1");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("vendors", |table| {
            table.id();
            table.big_integer("team_id");
            table.string("name");
            table.string("vat_id").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("assets", |table| {
            table.id();
            table.big_integer("team_id");
            table.string("asset_tag").nullable();
            table.string("serial_number").nullable();
            table.string("name").length(120);
            table.string("status").length(16).default("active");
            table.string("purchased_on").nullable();
            table.string("price").nullable();
            table.boolean("insured").default("0");
            table.big_integer("vendor_id").nullable();
            table.big_integer("assignee_id").nullable();
            table.string("notes").nullable();
            table.timestamps();
            table.soft_deletes();
            table.unique(["team_id", "serial_number"]);
        })
        .await?;
    tx.schema()
        .create("documents", |table| {
            table.id();
            table.big_integer("team_id");
            table.string("name");
            table.string("path");
            table.big_integer("size");
            table.timestamps();
        })
        .await?;
    Ok(())
}
