use std::error::Error as StdError;
use std::io::ErrorKind;

use sqlx::error::DatabaseError;
use sqlx::migrate::MigrateError;
use sqlx::sqlite::SqliteError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),

    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("record not found")]
    NotFound,

    #[error("invalid value for {field}: {value}")]
    InvalidValue { field: String, value: String },
}

pub(crate) type DbResult<T> = Result<T, DbError>;

const SQLITE_FULL: i32 = 13;
const SQLITE_IOERR_SHMSIZE: i32 = 4874;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Storage,
    Database,
}

impl Failure {
    pub fn of<'a>(chain: impl IntoIterator<Item = &'a (dyn StdError + 'static)>) -> Option<Self> {
        let mut found = None;
        for error in chain {
            let failure = if let Some(error) = error.downcast_ref::<DbError>() {
                Self::of_db(error)
            } else if let Some(error) = error.downcast_ref::<MigrateError>() {
                Some(Self::of_migrate(error))
            } else if let Some(error) = error.downcast_ref::<sqlx::Error>() {
                Some(Self::of_sqlx(error))
            } else if let Some(error) = error.downcast_ref::<SqliteError>() {
                Some(Self::of_code(error))
            } else if let Some(error) = error.downcast_ref::<std::io::Error>() {
                is_disk_full(error).then_some(Self::Storage)
            } else {
                None
            };

            match failure {
                Some(Self::Storage) => return Some(Self::Storage),
                Some(Self::Database) => found = Some(Self::Database),
                None => {}
            }
        }
        found
    }

    fn of_db(error: &DbError) -> Option<Self> {
        match error {
            DbError::Io(error) => is_disk_full(error).then_some(Self::Storage),
            DbError::Sqlx(error) => Some(Self::of_sqlx(error)),
            DbError::Migrate(error) => Some(Self::of_migrate(error)),
            DbError::NotFound | DbError::InvalidValue { .. } => None,
        }
    }

    fn of_migrate(error: &MigrateError) -> Self {
        match error {
            MigrateError::Execute(error) | MigrateError::ExecuteMigration(error, _) => {
                Self::of_sqlx(error)
            }
            _ => Self::Database,
        }
    }

    fn of_sqlx(error: &sqlx::Error) -> Self {
        match error {
            sqlx::Error::Io(error) if is_disk_full(error) => Self::Storage,
            sqlx::Error::Database(error) => Self::of_code(error.as_ref()),
            _ => Self::Database,
        }
    }

    fn of_code(error: &dyn DatabaseError) -> Self {
        let full = error
            .code()
            .and_then(|code| code.parse::<i32>().ok())
            .is_some_and(|code| code & 0xff == SQLITE_FULL || code == SQLITE_IOERR_SHMSIZE);

        if full { Self::Storage } else { Self::Database }
    }
}

fn is_disk_full(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlitePool;
    use std::borrow::Cow;

    fn classify(error: DbError) -> Option<Failure> {
        let error: Box<dyn StdError + 'static> = Box::new(error);
        let mut chain = Vec::new();
        let mut next: Option<&(dyn StdError + 'static)> = Some(&*error);
        while let Some(error) = next {
            chain.push(error);
            next = error.source();
        }
        Failure::of(chain)
    }

    #[tokio::test]
    async fn a_full_database_is_a_storage_failure() {
        let pool = SqlitePool::connect("sqlite::memory:").await.expect("open");
        sqlx::query("CREATE TABLE demo (data BLOB)")
            .execute(&pool)
            .await
            .expect("create");
        sqlx::query("PRAGMA max_page_count = 2")
            .execute(&pool)
            .await
            .expect("cap");
        let error = sqlx::query("INSERT INTO demo VALUES (zeroblob(100000))")
            .execute(&pool)
            .await
            .expect_err("the database is capped");

        assert_eq!(classify(error.into()), Some(Failure::Storage));
    }

    #[tokio::test]
    async fn a_broken_query_is_a_database_failure() {
        let pool = SqlitePool::connect("sqlite::memory:").await.expect("open");
        let error = sqlx::query("SELECT * FROM missing")
            .execute(&pool)
            .await
            .expect_err("no such table");

        assert_eq!(classify(error.into()), Some(Failure::Database));
    }

    #[derive(Debug, Error)]
    #[error("sqlite error {0}")]
    struct Coded(&'static str);

    impl DatabaseError for Coded {
        fn message(&self) -> &str {
            "coded"
        }

        fn code(&self) -> Option<Cow<'_, str>> {
            Some(self.0.into())
        }

        fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    #[test]
    fn other_sqlite_codes_are_database_failures() {
        let failure = |code| Failure::of_code(&Coded(code));

        assert_eq!(failure("13"), Failure::Storage);
        for code in ["10", "1546", "4618", "5386"] {
            assert_eq!(failure(code), Failure::Database, "code {code}");
        }
    }

    #[test]
    fn a_shm_that_cannot_grow_is_a_storage_failure() {
        assert_eq!(Failure::of_code(&Coded("4874")), Failure::Storage);
    }

    #[test]
    fn a_full_disk_is_a_storage_failure() {
        let error = std::io::Error::from(ErrorKind::StorageFull);
        assert_eq!(classify(error.into()), Some(Failure::Storage));
    }

    #[test]
    fn other_errors_are_not_database_failures() {
        let error = std::io::Error::from(ErrorKind::PermissionDenied);
        assert_eq!(classify(error.into()), None);
        assert_eq!(Failure::of(std::iter::empty()), None);
    }
}
