//! The adapter lives here rather than in `oneclient_java` so that crate builds
//! without sqlx and can test against `MemoryJavaStore`

use std::str::FromStr;

use oneclient_db::{DbPool, dao, models::JavaVersionRow};
use oneclient_java::{JavaRuntime, JavaStore, JavaVendor, StoreError, StoreResult};

pub struct SqlJavaStore {
    pool: DbPool,
}

impl SqlJavaStore {
    #[must_use]
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    async fn with_host(&self, row: JavaVersionRow) -> StoreResult<JavaRuntime> {
        let host = dao::java::host_of(&self.pool, &row.absolute_path)
            .await
            .map_err(StoreError::new)?;
        Ok(row_to_runtime(row, host))
    }
}

fn row_to_runtime(row: JavaVersionRow, host: String) -> JavaRuntime {
    JavaRuntime {
        absolute_path: row.absolute_path,
        major: row.major as u32,
        version: row.version,
        vendor: JavaVendor::from_str(&row.vendor).unwrap_or(JavaVendor::Other(row.vendor)),
        os_arch: row.os_arch,
        is_jdk: row.is_jdk,
        probe_version: row.probe_version.try_into().unwrap_or(0),
        host,
    }
}

#[async_trait::async_trait]
impl JavaStore for SqlJavaStore {
    async fn upsert(&self, runtime: &JavaRuntime) -> StoreResult<JavaRuntime> {
        let row = dao::java::insert(
            &self.pool,
            &runtime.absolute_path,
            runtime.major,
            &runtime.version,
            &runtime.vendor.to_string(),
            &runtime.os_arch,
            runtime.is_jdk,
            runtime.probe_version,
        )
        .await
        .map_err(StoreError::new)?;
        dao::java::set_host(&self.pool, &runtime.absolute_path, &runtime.host)
            .await
            .map_err(StoreError::new)?;

        Ok(row_to_runtime(row, runtime.host.clone()))
    }

    async fn get_by_path(&self, absolute_path: &str) -> StoreResult<Option<JavaRuntime>> {
        let Some(row) = dao::java::get_by_path(&self.pool, absolute_path)
            .await
            .map_err(StoreError::new)?
        else {
            return Ok(None);
        };
        self.with_host(row).await.map(Some)
    }

    async fn latest_by_major(&self, major: u32) -> StoreResult<Option<JavaRuntime>> {
        let Some(row) = dao::java::get_latest_by_major(&self.pool, major)
            .await
            .map_err(StoreError::new)?
        else {
            return Ok(None);
        };
        self.with_host(row).await.map(Some)
    }

    async fn delete_by_path(&self, absolute_path: &str) -> StoreResult<()> {
        dao::java::delete_by_path(&self.pool, absolute_path)
            .await
            .map_err(StoreError::new)
    }

    async fn list(&self) -> StoreResult<Vec<JavaRuntime>> {
        let mut hosts = dao::java::hosts(&self.pool)
            .await
            .map_err(StoreError::new)?;
        Ok(dao::java::list_all(&self.pool)
            .await
            .map_err(StoreError::new)?
            .into_iter()
            .map(|row| {
                let host = hosts.remove(&row.absolute_path).unwrap_or_default();
                row_to_runtime(row, host)
            })
            .collect())
    }
}
