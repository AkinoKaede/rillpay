use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE config
                    ADD COLUMN sweep_currency text NOT NULL DEFAULT 'USD',
                    ADD COLUMN large_threshold numeric DEFAULT 1000,
                    ADD COLUMN batch_trigger integer DEFAULT 16,
                    ADD COLUMN max_wait_hours integer DEFAULT 24,
                    ALTER COLUMN threshold DROP NOT NULL,
                    ADD CONSTRAINT config_threshold_positive CHECK (threshold IS NULL OR threshold > 0),
                    ADD CONSTRAINT config_large_threshold_positive CHECK (large_threshold IS NULL OR large_threshold > 0),
                    ADD CONSTRAINT config_batch_trigger_range CHECK (batch_trigger IS NULL OR batch_trigger BETWEEN 1 AND 64),
                    ADD CONSTRAINT config_max_wait_hours_range CHECK (max_wait_hours IS NULL OR max_wait_hours BETWEEN 1 AND 720),
                    ADD CONSTRAINT config_auto_sweep_has_trigger CHECK (
                        NOT auto_sweep
                        OR threshold IS NOT NULL
                        OR large_threshold IS NOT NULL
                        OR batch_trigger IS NOT NULL
                        OR max_wait_hours IS NOT NULL
                    );
                 CREATE OR REPLACE VIEW effective_rates AS
                 WITH configured AS (
                    SELECT r.fiat, r.coin, r.rate FROM rates r JOIN config c ON c.mode = r.mode
                 )
                 SELECT fiat, coin, rate, NULL::timestamptz AS updated FROM configured
                 UNION ALL
                 SELECT m.fiat, p.key AS coin, p.value::numeric AS rate, m.updated
                 FROM market m CROSS JOIN config c
                 CROSS JOIN LATERAL jsonb_each_text(m.prices) p
                 WHERE c.mode = 'auto' AND p.value::numeric > 0
                   AND m.updated > now() - make_interval(secs => c.ttl)
                   AND NOT EXISTS (
                      SELECT 1 FROM configured cfg WHERE cfg.fiat = m.fiat AND cfg.coin = p.key
                   )",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "DROP VIEW IF EXISTS effective_rates;
                 UPDATE config SET threshold = 50 WHERE threshold IS NULL;
                 ALTER TABLE config
                    DROP CONSTRAINT IF EXISTS config_auto_sweep_has_trigger,
                    DROP CONSTRAINT IF EXISTS config_max_wait_hours_range,
                    DROP CONSTRAINT IF EXISTS config_batch_trigger_range,
                    DROP CONSTRAINT IF EXISTS config_large_threshold_positive,
                    DROP CONSTRAINT IF EXISTS config_threshold_positive,
                    ALTER COLUMN threshold SET NOT NULL,
                    DROP COLUMN IF EXISTS max_wait_hours,
                    DROP COLUMN IF EXISTS batch_trigger,
                    DROP COLUMN IF EXISTS large_threshold,
                    DROP COLUMN IF EXISTS sweep_currency",
            )
            .await?;
        Ok(())
    }
}
