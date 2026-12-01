use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("payments", |table| {
            table.id();
            table.big_integer("user_id").nullable();
            table.string("visitor_hash").nullable();
            table.big_integer("gross");
            table.big_integer("net");
            table.string("currency");
            table.string("status");
            table.string("plan").nullable();
            table.timestamps();
        })
        .await
}
