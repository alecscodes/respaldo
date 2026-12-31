use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name").unique();
            table.string("password");
            table.remember_token();
            table.text("two_factor").nullable();
            table.boolean("is_admin");
            table.string("time_zone").default("UTC");
            table.string("quiet_from").default("22:00");
            table.string("quiet_until").default("08:00");
            table.timestamp("terms_accepted_at");
            table.timestamp("summary_sent_at").nullable();
            table.timestamp("closed_at").nullable();
            table.timestamps();
        })
        .await
}
