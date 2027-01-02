use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("invitations", |table| {
            table.id();
            table.big_integer("limit_gb").nullable();
            table.timestamp("expires_at");
            table.timestamp("used_at").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("channels", |table| {
            table.id();
            table.foreign_id("user_id").index().constrained();
            table.string("kind");
            table.text("address");
            table.text("token").nullable();
            table.text("last_error").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("problems", |table| {
            table.id();
            table.foreign_id("user_id").constrained();
            table.string("kind");
            table.string("about");
            table.timestamp("told_at").nullable();
            table.timestamp("snoozed_until").nullable();
            table.timestamp("solved_at").nullable();
            table.timestamps();
            table.unique(["user_id", "kind", "about"]);
        })
        .await?;
    tx.schema()
        .create("critical_apps", |table| {
            table.id();
            table.foreign_id("user_id").constrained();
            table.string("name");
            table.unique(["user_id", "name"]);
        })
        .await?;
    // By name and not by id, so that an entry says the same whatever happens to the users later.
    tx.schema()
        .create("audit_entries", |table| {
            table.id();
            table.string("account").index();
            table.string("actor").index();
            table.text("text");
            table.string("ip_address").length(45).nullable();
            table.timestamp("created_at");
        })
        .await
}
