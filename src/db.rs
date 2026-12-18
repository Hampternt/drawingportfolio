use crate::blueprint_doc::{self, Summary};
use crate::models::{
    AuthChallengeState, BlueprintAuthor, BlueprintNameOutcome, BlueprintNamedPlan, BlueprintPlan,
    BlueprintPlanSummary, BlueprintProject, BlueprintReachedPlan, BlueprintRevision,
    BlueprintSaveOutcome, BlueprintTokenAuth, BlueprintTokenRow, Collection, CollectionWithCount,
    CreateCollectionError, DrawingTaskWithImage, FoodItem, MealEntryWithFood, NewSortingAction,
    PasskeyCredential, PlanReach, Post, PostCounts, PostFilter, Session, SortingAction,
    SortingSession, SortingSessionSummary, TagWithCount, Targets, TaskImage, TokenScope, UserId,
    Viewer, Visibility,
};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row, SqlitePool,
};
use std::str::FromStr;

pub type DbPool = SqlitePool;

pub async fn connect(database_url: &str) -> DbPool {
    let options = SqliteConnectOptions::from_str(database_url)
        .expect("invalid DATABASE_URL")
        .create_if_missing(true);
    SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .expect("failed to connect to SQLite")
}

pub async fn run_migrations(pool: &DbPool) {
    sqlx::query(include_str!("../migrations/001_initial.sql"))
        .execute(pool)
        .await
        .expect("failed to run migrations");

    // Migration 002: idempotent — errors on duplicate column are intentionally ignored
    let _ = sqlx::query(include_str!("../migrations/002_add_post_fields.sql"))
        .execute(pool)
        .await;

    // Migration 003: nutrition tracker tables
    let _ = sqlx::query(include_str!("../migrations/003_nutrition.sql"))
        .execute(pool)
        .await;

    // Migration 004: image variant URLs (webp_url, avif_url)
    let _ = sqlx::query(include_str!("../migrations/004_add_image_variants.sql"))
        .execute(pool)
        .await;

    // Migration 005: package size for food items
    let _ = sqlx::query(include_str!("../migrations/005_add_package_size.sql"))
        .execute(pool)
        .await;

    // Migration 006: custom portion sizes for food items
    let _ = sqlx::query(include_str!("../migrations/006_add_custom_portions.sql"))
        .execute(pool)
        .await;

    // Migration 007: drawing task images and tasks
    sqlx::query(include_str!("../migrations/007_drawing_tasks.sql"))
        .execute(pool)
        .await
        .expect("failed to run drawing tasks migration");

    // Migration 008: meal slot per entry (breakfast/lunch/dinner/snack/other)
    let _ = sqlx::query(include_str!("../migrations/008_meal_slots.sql"))
        .execute(pool)
        .await;

    // Migration 009: daily nutrition targets (single row, single user)
    let _ = sqlx::query(include_str!("../migrations/009_targets.sql"))
        .execute(pool)
        .await;

    // Migration 010: food metadata — category, favourite flag, default portion
    let _ = sqlx::query(include_str!("../migrations/010_food_meta.sql"))
        .execute(pool)
        .await;

    // Migration 011: weight log + saved meals (recipes)
    let _ = sqlx::query(include_str!("../migrations/011_weights_recipes.sql"))
        .execute(pool)
        .await;

    // Migration 012: intrinsic image dimensions.
    //
    // The art feed lays cards out in a CSS multi-column masonry. Without
    // width/height on the <img>, each image reserves no height until it loads
    // and the column reflows under it. Storing the real ratio lets the browser
    // reserve the box up front.
    //
    // Existing rows keep 0 — no backfill. The originals are in object storage
    // and re-fetching them at startup would stall the boot for a layout
    // optimisation; post_card.html omits both attributes when either is 0, so
    // legacy rows render exactly as they did before.
    let _ = sqlx::query(include_str!("../migrations/012_image_dimensions.sql"))
        .execute(pool)
        .await;

    // Migration 013: visibility model — public / unlisted / hidden.
    //
    // Existing rows default to 'public'. Slice 1 took 012 for image dimensions,
    // so this is 013 even though the design handoff reserved 012 for it —
    // migration numbers follow ship order, not the order a document listed them.
    let _ = sqlx::query(include_str!("../migrations/013_post_visibility.sql"))
        .execute(pool)
        .await;

    // Migration 014: collections + tags (slice 3). Four new tables and two
    // indexes; no existing row is touched. The REFERENCES clauses are
    // documentation — the pool does not enable foreign_keys, so deletes clean
    // their own join rows in Rust.
    let _ = sqlx::query(include_str!("../migrations/014_collections_tags.sql"))
        .execute(pool)
        .await;

    // Migration 015: users. Creates the table, the one-owner index and the
    // seeded owner row. CREATE ... IF NOT EXISTS and INSERT OR IGNORE make the
    // whole file re-runnable, so this one gets `.expect()` — a failure here is
    // real, not the duplicate-column noise the ALTER migrations shrug off.
    sqlx::query(include_str!("../migrations/015_users.sql"))
        .execute(pool)
        .await
        .expect("failed to run users migration");

    // Migration 016: sessions.user_id + passkey_credentials.user_id.
    // ALTER-only, so `let _ =` for the duplicate-column error on re-run.
    let _ = sqlx::query(include_str!("../migrations/016_session_identity.sql"))
        .execute(pool)
        .await;

    // Migration 017: meal_entries.user_id + recipes.user_id. ALTER-only.
    let _ = sqlx::query(include_str!("../migrations/017_nutrition_user_id.sql"))
        .execute(pool)
        .await;

    // Migrations 018-020 rebuild tables rather than adding to them, so each is
    // guarded rather than `let _ =`.
    //
    // A rebuild is create/copy/drop/rename. A second pass over an
    // already-migrated table does not *error* — it copies every user's rows
    // back out as user 1 and drops the original. The duplicate-column
    // tolerance the ALTER migrations lean on is no protection, because there
    // is no duplicate column to trip over. The column check is what makes each
    // file run exactly once.
    //
    // **One guard per table, deliberately.** DDL statements auto-commit
    // individually — there is no enclosing transaction — so a single file that
    // renamed `weights` and then failed before renaming `targets` would leave
    // the next boot skipping the whole file over a half-migrated schema, with
    // the guard cheerfully reporting "already done" and the targets queries
    // failing at runtime against a baked `.sqlx` cache. Each guard therefore
    // checks exactly the table its own file rebuilds.
    if !column_exists(pool, "weights", "user_id").await {
        sqlx::query(include_str!("../migrations/018_weights_rebuild.sql"))
            .execute(pool)
            .await
            .expect("failed to rebuild weights for multi-user");
    }

    // The old targets table keys on `id`, the new one on `user_id`, so this is
    // an exact discriminator between the two schemas.
    if !column_exists(pool, "targets", "user_id").await {
        sqlx::query(include_str!("../migrations/019_targets_rebuild.sql"))
            .execute(pool)
            .await
            .expect("failed to rebuild targets for multi-user");
    }

    // Migration 020: per-user food preferences. Same reasoning — the three
    // DROP COLUMNs are not re-runnable, and the copy would re-attribute
    // everyone's preferences to the owner.
    //
    // `DROP COLUMN` requires SQLite 3.35+ (2021); sqlx bundles a far newer one,
    // so this is not a practical worry. Worth naming anyway: it runs under
    // `.expect()` on the startup path, so an older SQLite would be a boot
    // panic rather than a degraded page.
    if column_exists(pool, "food_items", "is_favourite").await {
        sqlx::query(include_str!("../migrations/020_user_food_prefs.sql"))
            .execute(pool)
            .await
            .expect("failed to split user food preferences");
    }

    // Migration 021: PIN lockout counters. ALTER-only, so `let _ =`.
    let _ = sqlx::query(include_str!("../migrations/021_pin_lockout.sql"))
        .execute(pool)
        .await;

    // Migration 022: food_items.base_name. ALTER-only, so `let _ =` — a second
    // run fails on the duplicate column and that failure is the idempotence.
    let _ = sqlx::query(include_str!("../migrations/022_food_base_name.sql"))
        .execute(pool)
        .await;

    // Migration 023: sorting sessions. A new table, not an ALTER and not a
    // rebuild — `CREATE ... IF NOT EXISTS` makes the file self-idempotent, so
    // this gets `.expect()`. A failure here is a real one, not the
    // duplicate-column noise the ALTER migrations shrug off.
    sqlx::query(include_str!("../migrations/023_sorting_sessions.sql"))
        .execute(pool)
        .await
        .expect("failed to run sorting sessions migration");

    // Migration 024: the live board's action log and the per-user loading
    // rules. Two more CREATE ... IF NOT EXISTS tables, same reasoning as 023.
    sqlx::query(include_str!("../migrations/024_sorting_live_board.sql"))
        .execute(pool)
        .await
        .expect("failed to run sorting live board migration");

    // Migration 025: Blueprints — the owner's projects and their plans. Two
    // CREATE ... IF NOT EXISTS tables, self-idempotent like 023 and 024.
    sqlx::query(include_str!("../migrations/025_blueprints.sql"))
        .execute(pool)
        .await
        .expect("failed to run blueprints migration");

    // Migration 026: the tokens an AI reads and edits plans with. One more
    // CREATE ... IF NOT EXISTS table.
    sqlx::query(include_str!("../migrations/026_blueprint_tokens.sql"))
        .execute(pool)
        .await
        .expect("failed to run blueprint tokens migration");

    // Migration 027: a plan's revisions, plus the backfill of each existing
    // plan's current state as its first one. The table is CREATE ... IF NOT
    // EXISTS and the backfill inserts only for a plan with no revision at its
    // current rev, so a second boot changes nothing.
    sqlx::query(include_str!("../migrations/027_blueprint_revisions.sql"))
        .execute(pool)
        .await
        .expect("failed to run blueprint revisions migration");
}

/// Whether `table` currently has a column named `column`.
///
/// The idempotence guard for migrations that rebuild a table rather than add to
/// it. `PRAGMA table_info` is the only portable way to ask SQLite this, and
/// asking is cheaper than the alternative — a rebuild that re-runs does not
/// fail loudly, it quietly re-attributes every row to one user.
async fn column_exists(pool: &DbPool, table: &str, column: &str) -> bool {
    let rows = sqlx::query(&format!("PRAGMA table_info({table})"))
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    rows.iter()
        .filter_map(|r| r.try_get::<String, _>("name").ok())
        .any(|name| name == column)
}

/// Builds the `LIKE` pattern for a caption search.
///
/// Escapes the escape character first, then LIKE's two wildcards, then wraps the
/// result in `%…%`. The order is not a style choice: escaping `%` before `\`
/// would send the second pass back over the backslashes the first one just
/// introduced and double them.
///
/// Without this, a search for `100%` becomes the pattern `%100%%`, which matches
/// every row in the table.
pub fn like_pattern(q: &str) -> String {
    let escaped = q
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// Normalizes a comma-separated tag list from a form field: trims, lowercases,
/// drops empties, dedupes preserving first occurrence, drops tags over 40
/// chars, and caps the result at 20 tags — all silently, no error path.
pub fn normalize_tags(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let tag = part.trim().to_lowercase();
        if tag.is_empty() || tag.chars().count() > 40 || out.contains(&tag) {
            continue; // empties, over-length and duplicates are silently dropped
        }
        out.push(tag);
        if out.len() == 20 {
            break; // max 20 tags per post — excess silently dropped
        }
    }
    out
}

/// Turns a collection name into a URL-safe slug: lowercase, runs of
/// non-alphanumerics collapsed to a single '-', with no leading or trailing
/// dash.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for c in name.chars() {
        if c.is_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            for lc in c.to_lowercase() {
                slug.push(lc);
            }
        } else {
            pending_dash = true; // runs of non-alphanumerics collapse to one '-'
        }
    }
    slug // leading/trailing '-' never appear by construction
}

/// One page of posts, filtered by `PostFilter`.
///
/// Asks for 21 rows to answer "is there another page?" without a COUNT; the
/// caller drops the 21st. SQLite's `LIKE` is ASCII-case-insensitive by default,
/// which is the behaviour the search wants — no `COLLATE NOCASE` needed.
///
/// One `query_as!` macro answers every combination of search, collection, tags
/// and (admin-only) visibility subset — each clause is an `(?n IS NULL OR …)`
/// guard rather than a branch. That used to be two hand-written branches (see
/// the git history for why: sqlx's SQLite macro was thought not to support
/// reusing a numbered placeholder), but the tag and visibility filters turn
/// "two branches" into "sixteen branches" the moment they cross each other, so
/// this rewrite proves the numbered-placeholder reuse works after all — `json_each`
/// on a `NULL` bind yields zero rows, which is what lets the `IS NULL` guard win
/// outright and keeps every filter compile-time checked, list params included.
///
/// The **viewer** is a bool bind (`?1`) for the same reason it always was:
/// crossing it with every other filter as literal branches would multiply out
/// of hand, not just double.
///
/// Migration 014 shipped `idx_posts_visibility_created`, so the caveat that used
/// to live here — no index over `(visibility, created_at DESC)` because the OR
/// predicate couldn't use one — no longer applies.
pub async fn get_posts_page(
    pool: &DbPool,
    filter: &PostFilter,
    page: i64,
    viewer: Viewer,
) -> Vec<Post> {
    let all = viewer.is_admin(); // ?1
    let pattern = filter.q.as_deref().map(like_pattern); // ?2
    let collection = filter.collection.as_deref(); // ?3
    let tags_json = if filter.tags.is_empty() {
        // ?4
        None
    } else {
        Some(serde_json::to_string(&filter.tags).unwrap())
    };
    let vis_json = filter
        .vis
        .as_ref()
        .map(|v| serde_json::to_string(v).unwrap()); // ?5
    let offset = page * 20; // ?6

    sqlx::query_as!(
        Post,
        r#"SELECT id, caption, image_url, webp_url, avif_url, format, file_size_bytes,
       created_at, image_width, image_height, visibility
FROM posts WHERE
    (?1 OR visibility = 'public')
AND (?2 IS NULL OR caption LIKE ?2 ESCAPE '\')
AND (?3 IS NULL OR id IN
     (SELECT post_id FROM post_collections pc
      JOIN collections c ON c.id = pc.collection_id WHERE c.slug = ?3))
AND (?4 IS NULL OR id IN
     (SELECT post_id FROM post_tags pt
      JOIN tags t ON t.id = pt.tag_id
      WHERE t.name IN (SELECT value FROM json_each(?4))
      GROUP BY post_id
      HAVING COUNT(DISTINCT t.id) = json_array_length(?4)))
AND (?5 IS NULL OR visibility IN (SELECT value FROM json_each(?5)))
ORDER BY created_at DESC LIMIT 21 OFFSET ?6"#,
        all,
        pattern,
        collection,
        tags_json,
        vis_json,
        offset
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// The real total for the page head.
///
/// Called only on a full page render — never on HTMX pagination, where the head
/// is not re-rendered and the COUNT would be wasted work on every Load more.
///
/// The `AS "n: i64"` override is load-bearing: sqlx infers SQLite's `COUNT(*)`
/// as `i32`.
///
/// Note there is **no viewer branch in the SQL at all**. The query counts every
/// state and the viewer decides only what `total` means, which keeps the
/// viewer-dependence to one line of Rust instead of a second pair of branches.
pub async fn count_posts(pool: &DbPool, filter: &PostFilter, viewer: Viewer) -> PostCounts {
    struct Row {
        visibility: String,
        n: i64,
    }

    let pattern = filter.q.as_deref().map(like_pattern); // ?1
    let collection = filter.collection.as_deref(); // ?2
    let tags_json = if filter.tags.is_empty() {
        // ?3
        None
    } else {
        Some(serde_json::to_string(&filter.tags).unwrap())
    };
    let vis_json = filter
        .vis
        .as_ref()
        .map(|v| serde_json::to_string(v).unwrap()); // ?4

    let rows: Vec<Row> = sqlx::query_as!(
        Row,
        r#"SELECT visibility AS "visibility!: String", COUNT(*) AS "n: i64"
FROM posts WHERE
    (?1 IS NULL OR caption LIKE ?1 ESCAPE '\')
AND (?2 IS NULL OR id IN
     (SELECT post_id FROM post_collections pc
      JOIN collections c ON c.id = pc.collection_id WHERE c.slug = ?2))
AND (?3 IS NULL OR id IN
     (SELECT post_id FROM post_tags pt
      JOIN tags t ON t.id = pt.tag_id
      WHERE t.name IN (SELECT value FROM json_each(?3))
      GROUP BY post_id
      HAVING COUNT(DISTINCT t.id) = json_array_length(?3)))
AND (?4 IS NULL OR visibility IN (SELECT value FROM json_each(?4)))
GROUP BY visibility"#,
        pattern,
        collection,
        tags_json,
        vis_json
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut counts = PostCounts::default();
    // GROUP BY returns no row for a state with zero posts, so accumulate into
    // defaults rather than indexing the result. A portfolio with nothing hidden
    // is the normal case, not an edge one.
    for row in rows {
        match Visibility::from_row(&row.visibility) {
            Visibility::Public => counts.public = row.n,
            Visibility::Unlisted => counts.unlisted = row.n,
            Visibility::Hidden => counts.hidden = row.n,
        }
    }
    counts.total = if viewer.is_admin() {
        counts.public + counts.unlisted + counts.hidden
    } else {
        counts.public
    };
    counts
}

/// One post, or `None` when this viewer may not have it.
///
/// A missing id and a hidden post are the same answer on purpose: the caller
/// turns both into a 404, so from outside they are indistinguishable. A
/// distinguishable error would confirm the row exists, which is the one fact
/// hiding it is meant to withhold.
///
/// `unlisted` is deliberately **not** filtered here — reachable by permalink
/// while absent from the feed is the entire definition of the state.
pub async fn get_post_by_id(pool: &DbPool, id: i64, viewer: Viewer) -> Option<Post> {
    let post = sqlx::query_as!(Post,
        "SELECT id, caption, image_url, webp_url, avif_url, format, file_size_bytes, created_at, image_width, image_height, visibility FROM posts WHERE id = ?", id
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    match (Visibility::from_row(&post.visibility), viewer) {
        (Visibility::Hidden, Viewer::Visitor) => None,
        _ => Some(post),
    }
}

/// Sets one post's state. `false` means no such id, which the route turns into
/// a 404.
pub async fn set_post_visibility(pool: &DbPool, id: i64, visibility: Visibility) -> bool {
    let value = visibility.as_str();
    sqlx::query!("UPDATE posts SET visibility = ? WHERE id = ?", value, id)
        .execute(pool)
        .await
        .map(|r| r.rows_affected() == 1)
        .unwrap_or(false)
}

// ── Collections & tags (migration 014) ──────────────────────────────────────
//
// The pool never sets the foreign_keys pragma, so nothing here relies on
// ON DELETE CASCADE — every delete cleans its own join rows in a transaction,
// following `delete_task_image` (below, ~line 1080).

/// Every collection with its post count, ordered by name.
///
/// Viewer-aware: an admin's count is every member post; a visitor's is public
/// members only. `LEFT JOIN` on purpose — an admin sees an empty collection
/// (count 0) they just created, because deleting it needs a row to click. A
/// visitor never sees a collection whose visible count is 0.
pub async fn list_collections_with_counts(
    pool: &DbPool,
    viewer: Viewer,
) -> Vec<CollectionWithCount> {
    if viewer.is_admin() {
        sqlx::query_as!(
            CollectionWithCount,
            r#"SELECT c.id AS "id!: i64", c.name, c.slug, COUNT(pc.post_id) AS "count!: i64"
               FROM collections c
               LEFT JOIN post_collections pc ON pc.collection_id = c.id
               GROUP BY c.id, c.name, c.slug
               ORDER BY c.name ASC"#
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
    } else {
        sqlx::query_as!(
            CollectionWithCount,
            r#"SELECT c.id AS "id!: i64", c.name, c.slug, COUNT(p.id) AS "count!: i64"
               FROM collections c
               LEFT JOIN post_collections pc ON pc.collection_id = c.id
               LEFT JOIN posts p ON p.id = pc.post_id AND p.visibility = 'public'
               GROUP BY c.id, c.name, c.slug
               HAVING COUNT(p.id) > 0
               ORDER BY c.name ASC"#
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
    }
}

/// Every tag with its post count, ordered by name.
///
/// `INNER JOIN` through `post_tags` to `posts` on purpose — an orphan tag (no
/// posts left carrying it) naturally disappears for everyone, no `HAVING`
/// needed. Viewer-aware: a visitor additionally loses tags whose public count
/// is 0, via the `WHERE` clause on `posts.visibility`.
pub async fn list_tags_with_counts(pool: &DbPool, viewer: Viewer) -> Vec<TagWithCount> {
    if viewer.is_admin() {
        sqlx::query_as!(
            TagWithCount,
            r#"SELECT t.name, COUNT(*) AS "count!: i64"
               FROM tags t
               INNER JOIN post_tags pt ON pt.tag_id = t.id
               INNER JOIN posts p ON p.id = pt.post_id
               GROUP BY t.id, t.name
               ORDER BY t.name ASC"#
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
    } else {
        sqlx::query_as!(
            TagWithCount,
            r#"SELECT t.name, COUNT(*) AS "count!: i64"
               FROM tags t
               INNER JOIN post_tags pt ON pt.tag_id = t.id
               INNER JOIN posts p ON p.id = pt.post_id
               WHERE p.visibility = 'public'
               GROUP BY t.id, t.name
               ORDER BY t.name ASC"#
        )
        .fetch_all(pool)
        .await
        .unwrap_or_default()
    }
}

/// Creates a collection, slugging the trimmed name for the URL/dedup key
/// while storing the trimmed name as typed (display case preserved).
///
/// A slug that comes out empty (the name was pure punctuation/whitespace)
/// fails fast with `InvalidName` before touching the database. Otherwise the
/// insert is attempted directly — detecting the UNIQUE violation on `slug`
/// rather than pre-checking, since a pre-check races a concurrent insert of
/// the same slug. On that violation, the existing row is re-read by slug and
/// its name is returned so the caller can say "you already have one".
pub async fn create_collection(
    pool: &DbPool,
    name: &str,
) -> Result<Collection, CreateCollectionError> {
    let trimmed = name.trim();
    let slug = slugify(trimmed);
    if slug.is_empty() {
        return Err(CreateCollectionError::InvalidName);
    }

    let inserted = sqlx::query!(
        "INSERT INTO collections (name, slug) VALUES (?, ?) RETURNING id",
        trimmed,
        slug
    )
    .fetch_one(pool)
    .await;

    let id = match inserted {
        Ok(row) => row.id,
        Err(e) => {
            let is_unique_violation = e
                .as_database_error()
                .map(|db_err| db_err.is_unique_violation())
                .unwrap_or(false);
            if !is_unique_violation {
                return Err(CreateCollectionError::InvalidName);
            }
            let existing = sqlx::query_as!(
                Collection,
                r#"SELECT id AS "id!: i64", name, slug, created_at FROM collections WHERE slug = ?"#,
                slug
            )
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            return match existing {
                Some(c) => Err(CreateCollectionError::DuplicateSlug(c.name)),
                None => Err(CreateCollectionError::InvalidName),
            };
        }
    };

    let collection = sqlx::query_as!(
        Collection,
        "SELECT id, name, slug, created_at FROM collections WHERE id = ?",
        id
    )
    .fetch_one(pool)
    .await
    .expect("failed to fetch inserted collection");
    Ok(collection)
}

/// Deletes a collection and its membership rows, leaving member posts intact.
/// Returns a bool; the route ignores this and re-renders the rail fragment either way (idempotent by contract).
pub async fn delete_collection(pool: &DbPool, id: i64) -> bool {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => return false,
    };

    if sqlx::query!("DELETE FROM post_collections WHERE collection_id = ?", id)
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return false;
    }

    let result = sqlx::query!("DELETE FROM collections WHERE id = ?", id)
        .execute(&mut *tx)
        .await;

    match result {
        Ok(r) if r.rows_affected() == 1 => {
            tx.commit().await.ok();
            true
        }
        _ => false,
    }
}

/// A transaction that takes SQLite's write lock as it opens, for a function
/// that reads and then writes. A plain (deferred) transaction reads under a
/// shared lock and then asks for the write lock; if another connection holds
/// it then, SQLite fails the upgrade at once with "database is locked", the
/// busy timeout notwithstanding. `BEGIN IMMEDIATE` waits for the lock (up to
/// the busy timeout) instead, so a read-then-write never fails because
/// something else, an AI saving a plan say, was writing at that moment.
async fn begin_immediate(
    pool: &DbPool,
) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

/// Replaces a post's tag set wholesale. Callers pass already-normalized tags
/// (`normalize_tags` is applied once, at the form/PATCH edge) — this function
/// does not re-normalize. `false` if the post does not exist; the `tags`
/// table gains no new row in that case.
pub async fn set_post_tags(pool: &DbPool, post_id: i64, tags: &[String]) -> bool {
    let mut tx = match begin_immediate(pool).await {
        Ok(tx) => tx,
        Err(_) => return false,
    };

    let post_exists = sqlx::query!("SELECT id FROM posts WHERE id = ?", post_id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten()
        .is_some();
    if !post_exists {
        return false;
    }

    if sqlx::query!("DELETE FROM post_tags WHERE post_id = ?", post_id)
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return false;
    }

    for tag in tags {
        if sqlx::query!("INSERT OR IGNORE INTO tags (name) VALUES (?)", tag)
            .execute(&mut *tx)
            .await
            .is_err()
        {
            return false;
        }
        let tag_id = match sqlx::query!("SELECT id FROM tags WHERE name = ?", tag)
            .fetch_optional(&mut *tx)
            .await
            .ok()
            .flatten()
        {
            Some(row) => row.id,
            None => return false,
        };
        if sqlx::query!(
            "INSERT INTO post_tags (post_id, tag_id) VALUES (?, ?)",
            post_id,
            tag_id
        )
        .execute(&mut *tx)
        .await
        .is_err()
        {
            return false;
        }
    }

    tx.commit().await.is_ok()
}

/// Plain caption update. `false` for an unknown id.
pub async fn update_post_caption(pool: &DbPool, post_id: i64, caption: &str) -> bool {
    sqlx::query!(
        "UPDATE posts SET caption = ? WHERE id = ?",
        caption,
        post_id
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected() == 1)
    .unwrap_or(false)
}

/// Adds a post to a collection, idempotently. `false` if either the post or
/// the collection is missing — the FK pragma is off, so a dangling insert
/// would otherwise succeed silently. A second call with the same pair is
/// still `true`, and still leaves exactly one join row (`INSERT OR IGNORE`
/// on the composite primary key).
pub async fn add_post_to_collection(pool: &DbPool, post_id: i64, collection_id: i64) -> bool {
    let post_exists = sqlx::query!("SELECT id FROM posts WHERE id = ?", post_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .is_some();
    if !post_exists {
        return false;
    }
    let collection_exists = sqlx::query!("SELECT id FROM collections WHERE id = ?", collection_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .is_some();
    if !collection_exists {
        return false;
    }

    sqlx::query!(
        "INSERT OR IGNORE INTO post_collections (post_id, collection_id) VALUES (?, ?)",
        post_id,
        collection_id
    )
    .execute(pool)
    .await
    .is_ok()
}

/// Removes a post from a collection, idempotently — the route re-renders the
/// checklist either way, so `true` regardless of whether a row was there.
pub async fn remove_post_from_collection(pool: &DbPool, post_id: i64, collection_id: i64) -> bool {
    sqlx::query!(
        "DELETE FROM post_collections WHERE post_id = ? AND collection_id = ?",
        post_id,
        collection_id
    )
    .execute(pool)
    .await
    .ok();
    true
}

/// A post's tags, name-ordered.
pub async fn get_post_tags(pool: &DbPool, post_id: i64) -> Vec<String> {
    sqlx::query!(
        "SELECT t.name FROM post_tags pt JOIN tags t ON t.id = pt.tag_id WHERE pt.post_id = ? ORDER BY t.name",
        post_id
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|row| row.name)
    .collect()
}

/// A post's collection memberships, id-ordered.
pub async fn get_post_collection_ids(pool: &DbPool, post_id: i64) -> Vec<i64> {
    sqlx::query!(
        "SELECT collection_id FROM post_collections WHERE post_id = ? ORDER BY collection_id",
        post_id
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|row| row.collection_id)
    .collect()
}

#[allow(clippy::too_many_arguments)]
pub async fn insert_post(
    pool: &DbPool,
    caption: &str,
    image_url: &str,
    webp_url: &str,
    avif_url: &str,
    format: &str,
    file_size_bytes: i64,
    image_width: i64,
    image_height: i64,
    visibility: Visibility,
) -> Post {
    let visibility = visibility.as_str();
    let id = sqlx::query!(
        "INSERT INTO posts (caption, image_url, webp_url, avif_url, format, file_size_bytes, image_width, image_height, visibility) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        caption, image_url, webp_url, avif_url, format, file_size_bytes, image_width, image_height, visibility
    )
    .fetch_one(pool)
    .await
    .expect("failed to insert post")
    .id;

    sqlx::query_as!(Post,
        "SELECT id, caption, image_url, webp_url, avif_url, format, file_size_bytes, created_at, image_width, image_height, visibility FROM posts WHERE id = ?", id
    )
    .fetch_one(pool)
    .await
    .expect("failed to fetch inserted post")
}

pub async fn update_post_avif_url(
    pool: &DbPool,
    id: i64,
    avif_url: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE posts SET avif_url = ? WHERE id = ?", avif_url, id)
        .execute(pool)
        .await?;
    Ok(())
}

pub struct PostUrls {
    pub image_url: String,
    pub webp_url: String,
    pub avif_url: String,
}

pub async fn delete_post_and_get_urls(pool: &DbPool, id: i64) -> Option<PostUrls> {
    let mut tx = begin_immediate(pool).await.ok()?;

    let row = sqlx::query!(
        "SELECT image_url, webp_url, avif_url FROM posts WHERE id = ?",
        id
    )
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();

    if let Some(r) = row {
        // The pool never sets the foreign_keys pragma, so ON DELETE CASCADE
        // never fires — join rows are cleaned explicitly before the post row
        // goes, or they'd dangle and corrupt every tag/collection count.
        // Orphaned tags themselves are left in place (the spec's recorded
        // trade-off); only join rows are not.
        sqlx::query!("DELETE FROM post_tags WHERE post_id = ?", id)
            .execute(&mut *tx)
            .await
            .ok();
        sqlx::query!("DELETE FROM post_collections WHERE post_id = ?", id)
            .execute(&mut *tx)
            .await
            .ok();
        sqlx::query!("DELETE FROM posts WHERE id = ?", id)
            .execute(&mut *tx)
            .await
            .ok();
        tx.commit().await.ok();
        Some(PostUrls {
            image_url: r.image_url,
            webp_url: r.webp_url,
            avif_url: r.avif_url,
        })
    } else {
        tx.rollback().await.ok();
        None
    }
}

pub async fn create_session(pool: &DbPool, id: &str, expires_at: &str, user_id: i64) {
    sqlx::query!(
        "INSERT INTO sessions (id, expires_at, user_id) VALUES (?, ?, ?)",
        id,
        expires_at,
        user_id
    )
    .execute(pool)
    .await
    .expect("failed to create session");
}

/// Loads a live session together with its user's identity and flags.
///
/// The `JOIN` is deliberate: this runs on every authenticated request, and the
/// admin flags have to be answered in the same round-trip. An INNER JOIN also
/// makes an orphaned session — one whose user was deleted — read as logged out
/// rather than as a session with no permissions, which is the safe direction.
pub async fn get_session(pool: &DbPool, id: &str) -> Option<Session> {
    sqlx::query_as!(Session,
        r#"SELECT s.id as "id!", s.expires_at as "expires_at!", s.user_id as "user_id!",
                  u.name as "user_name!", u.is_owner as "is_owner!: bool", u.is_admin as "is_admin!: bool"
           FROM sessions s
           JOIN users u ON u.id = s.user_id
           WHERE s.id = ? AND s.expires_at > datetime('now')"#,
        id
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// The id of the single owner row.
///
/// Looked up rather than hardcoded to 1: migration 015 seeds it there, but the
/// one-owner index — not the literal id — is what the invariant rests on.
pub async fn get_owner_user_id(pool: &DbPool) -> Option<i64> {
    sqlx::query_scalar!(r#"SELECT id as "id!" FROM users WHERE is_owner = 1"#)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

// ── Users ─────────────────────────────────────────────────────────────────────
//
// The owner invariants live here, in SQL, not in the management template. A
// hidden button is a UI convenience; `AND is_owner = 0` is the rule. Every
// destructive user operation carries it, so the owner cannot be deleted or
// demoted even by a hand-made request.

/// Every account, owner first then alphabetical — the management list.
pub async fn list_users(pool: &DbPool) -> Vec<crate::models::UserRow> {
    sqlx::query_as!(
        crate::models::UserRow,
        r#"SELECT id as "id!", name as "name!",
                  is_owner as "is_owner!: bool", is_admin as "is_admin!: bool",
                  (pin_hash IS NOT NULL) as "has_pin!: bool",
                  (locked_until IS NOT NULL AND locked_until > datetime('now')) as "is_locked!: bool",
                  created_at as "created_at!"
           FROM users ORDER BY is_owner DESC, name COLLATE NOCASE ASC"#
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// Looks a user up by name for the PIN login path.
///
/// `users.name` is `UNIQUE COLLATE NOCASE`, so this matches case-insensitively
/// and someone who typed "Alex" logs in as "alex". `pin_hash` collapses to an
/// empty string when unset, which `verify_pin` rejects — an account with no PIN
/// (the owner, on a passkey) must not be reachable with an empty one.
pub async fn get_user_by_name(pool: &DbPool, name: &str) -> Option<crate::models::UserAuth> {
    sqlx::query_as!(
        crate::models::UserAuth,
        r#"SELECT id as "id!",
                  COALESCE(pin_hash, '') as "pin_hash!: String",
                  failed_pin_attempts as "failed_pin_attempts!",
                  (locked_until IS NOT NULL AND locked_until > datetime('now')) as "is_locked!: bool"
           FROM users WHERE name = ?"#,
        name
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Creates a member account. Never an owner and never an admin — the owner is
/// seeded by migration 015 and admin is granted separately and deliberately.
pub async fn create_user(pool: &DbPool, name: &str, pin_hash: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"INSERT INTO users (name, pin_hash, is_owner, is_admin) VALUES (?, ?, 0, 0) RETURNING id as "id!""#,
        name,
        pin_hash
    )
    .fetch_one(pool)
    .await
}

/// Sets a user's PIN and clears any lockout — used both for the owner
/// resetting a forgotten PIN and for a member changing their own.
pub async fn set_user_pin(pool: &DbPool, id: i64, pin_hash: &str) -> bool {
    sqlx::query!(
        "UPDATE users SET pin_hash = ?, failed_pin_attempts = 0, locked_until = NULL WHERE id = ?",
        pin_hash,
        id
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false)
}

/// Records a wrong PIN, locking the account once the budget is spent.
///
/// The lock is written as an absolute timestamp rather than a countdown so it
/// survives restarts — an attacker who can bounce the process must not be able
/// to reset their own budget.
pub async fn record_failed_pin(pool: &DbPool, id: i64) {
    let max = crate::pin::MAX_PIN_ATTEMPTS;
    let mins = format!("+{} minutes", crate::pin::LOCKOUT_MINUTES);
    sqlx::query!(
        "UPDATE users
         SET failed_pin_attempts = failed_pin_attempts + 1,
             locked_until = CASE WHEN failed_pin_attempts + 1 >= ?
                                 THEN datetime('now', ?) ELSE locked_until END
         WHERE id = ?",
        max,
        mins,
        id
    )
    .execute(pool)
    .await
    .ok();
}

/// Clears the failure budget after a successful login.
pub async fn clear_failed_pins(pool: &DbPool, id: i64) {
    sqlx::query!(
        "UPDATE users SET failed_pin_attempts = 0, locked_until = NULL WHERE id = ?",
        id
    )
    .execute(pool)
    .await
    .ok();
}

/// Grants or revokes art-portfolio admin. Refuses to touch the owner.
///
/// The owner already reads as an effective admin without the flag, so writing
/// it would be a no-op at best; refusing outright means "revoke admin" can
/// never be aimed at the one account that must keep it.
pub async fn set_user_admin(pool: &DbPool, id: i64, is_admin: bool) -> bool {
    let flag = i64::from(is_admin);
    sqlx::query!(
        "UPDATE users SET is_admin = ? WHERE id = ? AND is_owner = 0",
        flag,
        id
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false)
}

pub async fn rename_user(pool: &DbPool, id: i64, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE users SET name = ? WHERE id = ?", name, id)
        .execute(pool)
        .await
        .map(|_| ())
}

/// Deletes a member and everything of theirs. Refuses the owner.
///
/// The deletes are explicit because the pool runs with `foreign_keys` off, so
/// nothing cascades on its own. Order matters only for readability — none of
/// these constrain each other — but *completeness* matters a great deal: a
/// missed table leaves rows keyed to an id that `AUTOINCREMENT` will eventually
/// hand to somebody else, and the next member to be created would inherit a
/// stranger's food log.
pub async fn delete_user(pool: &DbPool, id: i64) -> bool {
    // Guard first: if this is the owner, touch nothing at all.
    let deleted = sqlx::query!("DELETE FROM users WHERE id = ? AND is_owner = 0", id)
        .execute(pool)
        .await
        .map(|r| r.rows_affected() > 0)
        .unwrap_or(false);
    if !deleted {
        return false;
    }

    for stmt in [
        "DELETE FROM sessions WHERE user_id = ?",
        "DELETE FROM passkey_credentials WHERE user_id = ?",
        "DELETE FROM meal_entries WHERE user_id = ?",
        "DELETE FROM weights WHERE user_id = ?",
        "DELETE FROM targets WHERE user_id = ?",
        "DELETE FROM user_food_prefs WHERE user_id = ?",
        "DELETE FROM recipe_items WHERE recipe_id IN (SELECT id FROM recipes WHERE user_id = ?)",
        "DELETE FROM recipes WHERE user_id = ?",
    ] {
        sqlx::query(stmt).bind(id).execute(pool).await.ok();
    }
    true
}

/// Resolves a passkey credential id to the user that registered it.
///
/// This is what makes a passkey login mean "you are this person" rather than
/// "someone with a valid passkey".
pub async fn get_credential_user_id(pool: &DbPool, cred_id: &str) -> Option<i64> {
    sqlx::query_scalar!(
        r#"SELECT user_id as "user_id!" FROM passkey_credentials WHERE id = ?"#,
        cred_id
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

pub async fn delete_session(pool: &DbPool, id: &str) {
    sqlx::query!("DELETE FROM sessions WHERE id = ?", id)
        .execute(pool)
        .await
        .ok();
}

pub async fn cleanup_expired(pool: &DbPool) {
    let sessions = sqlx::query!("DELETE FROM sessions WHERE expires_at <= datetime('now')")
        .execute(pool)
        .await
        .ok();
    let challenges =
        sqlx::query!("DELETE FROM auth_challenge_state WHERE expires_at <= datetime('now')")
            .execute(pool)
            .await
            .ok();

    let session_rows = sessions.map(|r| r.rows_affected()).unwrap_or(0);
    let challenge_rows = challenges.map(|r| r.rows_affected()).unwrap_or(0);
    tracing::info!(
        "cleanup: removed {session_rows} expired sessions, {challenge_rows} expired challenges"
    );
}

pub async fn get_all_credentials(pool: &DbPool) -> Vec<PasskeyCredential> {
    sqlx::query_as!(
        PasskeyCredential,
        r#"SELECT id as "id!", passkey_json as "passkey_json!" FROM passkey_credentials"#
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

pub async fn save_credential(pool: &DbPool, id: &str, passkey_json: &str, user_id: i64) {
    sqlx::query!(
        "INSERT OR REPLACE INTO passkey_credentials (id, passkey_json, user_id) VALUES (?, ?, ?)",
        id,
        passkey_json,
        user_id
    )
    .execute(pool)
    .await
    .expect("failed to save credential");
}

pub async fn save_challenge(pool: &DbPool, id: &str, state_json: &str, expires_at: &str) {
    sqlx::query!(
        "INSERT INTO auth_challenge_state (id, state_json, expires_at) VALUES (?, ?, ?)",
        id,
        state_json,
        expires_at
    )
    .execute(pool)
    .await
    .expect("failed to save challenge");
}

pub async fn take_challenge(pool: &DbPool, id: &str) -> Option<AuthChallengeState> {
    let mut tx = begin_immediate(pool).await.ok()?;

    let row = sqlx::query_as!(AuthChallengeState,
        r#"SELECT id as "id!", state_json as "state_json!" FROM auth_challenge_state WHERE id = ? AND expires_at > datetime('now')"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();

    if row.is_some() {
        sqlx::query!("DELETE FROM auth_challenge_state WHERE id = ?", id)
            .execute(&mut *tx)
            .await
            .ok();
        tx.commit().await.ok();
    } else {
        tx.rollback().await.ok();
    }

    row
}

/// The food catalog is shared; the opinions about it are not.
///
/// `food_items` rows are common property — that is the point of one catalog,
/// and it is what makes a barcode scan by one person useful to everyone. But
/// "is this a favourite", "what portion do I usually take" and "what custom
/// portions do I want offered" are personal, so they live in `user_food_prefs`
/// and arrive by LEFT JOIN.
///
/// The join is LEFT and the values are COALESCEd because *no preference row* is
/// the normal state: a food you have never favourited or sized simply has no
/// row, and must read as "not a favourite, no custom portions" rather than
/// vanishing from the catalog — which is exactly what an INNER JOIN would do.
///
/// The column list is repeated across the four readers rather than shared in a
/// constant: `query_as!` checks its SQL against the live schema at compile
/// time, and it can only do that for a string literal. A shared `const` would
/// buy tidiness by giving up the check that makes these queries safe to change.
pub async fn get_food_items(pool: &DbPool, user: UserId) -> Vec<FoodItem> {
    let uid = user.get();
    sqlx::query_as!(
        FoodItem,
        r#"SELECT
            fi.id, fi.name, fi.brand, fi.barcode, fi.calories, fi.protein, fi.carbs,
            fi.fat, fi.fiber, fi.sugar, fi.sodium, fi.saturated_fat, fi.package_size,
            COALESCE(p.custom_portions, '') as "custom_portions!",
            fi.image_url, fi.category, fi.base_name as "base_name!",
            COALESCE(p.is_favourite, 0) as "is_favourite!",
            p.default_portion_g, fi.created_at
        FROM food_items fi
        LEFT JOIN user_food_prefs p ON p.food_item_id = fi.id AND p.user_id = ?
        ORDER BY fi.name ASC"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

pub async fn search_food_items(pool: &DbPool, q: &str, user: UserId) -> Vec<FoodItem> {
    let pattern = format!("%{}%", q);
    let uid = user.get();
    sqlx::query_as!(
        FoodItem,
        r#"SELECT
            fi.id, fi.name, fi.brand, fi.barcode, fi.calories, fi.protein, fi.carbs,
            fi.fat, fi.fiber, fi.sugar, fi.sodium, fi.saturated_fat, fi.package_size,
            COALESCE(p.custom_portions, '') as "custom_portions!",
            fi.image_url, fi.category, fi.base_name as "base_name!",
            COALESCE(p.is_favourite, 0) as "is_favourite!",
            p.default_portion_g, fi.created_at
        FROM food_items fi
        LEFT JOIN user_food_prefs p ON p.food_item_id = fi.id AND p.user_id = ?
        WHERE fi.name LIKE ? OR fi.brand LIKE ?
        ORDER BY fi.name ASC LIMIT 20"#,
        uid,
        pattern,
        pattern
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

pub async fn insert_food_item(
    pool: &DbPool,
    name: &str,
    brand: &str,
    barcode: Option<&str>,
    calories: f64,
    protein: f64,
    carbs: f64,
    fat: f64,
    fiber: f64,
    sugar: f64,
    sodium: f64,
    saturated_fat: f64,
    package_size: Option<f64>,
    // Sits next to package_size because it names it: the pair is "pack" + 500 g.
    base_name: &str,
    custom_portions: &str,
    image_url: &str,
    user: UserId,
) -> FoodItem {
    let uid = user.get();
    let id = sqlx::query!(
        "INSERT INTO food_items (name, brand, barcode, calories, protein, carbs, fat, fiber, sugar, sodium, saturated_fat, package_size, base_name, image_url) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        name, brand, barcode, calories, protein, carbs, fat, fiber, sugar, sodium, saturated_fat, package_size, base_name, image_url
    )
    .fetch_one(pool)
    .await
    .expect("failed to insert food item")
    .id;

    // The food joins the shared catalog; the custom portions the adder typed in
    // are *their* preference and land in their own row. Skipped when empty so
    // the prefs table only holds actual opinions.
    if !custom_portions.is_empty() {
        sqlx::query!(
            "INSERT INTO user_food_prefs (user_id, food_item_id, custom_portions) VALUES (?, ?, ?)
             ON CONFLICT(user_id, food_item_id) DO UPDATE SET custom_portions = excluded.custom_portions",
            uid, id, custom_portions
        )
        .execute(pool)
        .await
        .ok();
    }

    get_food_item(pool, id, user)
        .await
        .expect("failed to fetch inserted food item")
}

/// Deletes a food from the **shared** catalog, for everybody.
///
/// Deliberately not scoped to a user: there is one catalog, so there is one
/// delete. It takes no [`UserId`] because there is no per-user variant of this
/// to get wrong — the entry rows and preference rows it orphans belong to
/// whoever logged them, and are cleaned regardless of who pressed the button.
///
/// That the button is available to any signed-in user is a deliberate carry-
/// over of the single-user behaviour, and the one place where members can
/// affect each other's experience. Restricting it is a pack 4 question.
pub async fn delete_food_item(pool: &DbPool, id: i64) -> Option<String> {
    let mut tx = begin_immediate(pool).await.ok()?;

    let row = sqlx::query!("SELECT image_url FROM food_items WHERE id = ?", id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten();

    if let Some(r) = row {
        sqlx::query!("DELETE FROM food_items WHERE id = ?", id)
            .execute(&mut *tx)
            .await
            .ok();
        // Preference rows do not cascade — the pool has foreign_keys off, so
        // they are cleared here or they linger and re-attach to whatever id
        // AUTOINCREMENT hands out next.
        sqlx::query!("DELETE FROM user_food_prefs WHERE food_item_id = ?", id)
            .execute(&mut *tx)
            .await
            .ok();
        tx.commit().await.ok();
        Some(r.image_url)
    } else {
        tx.rollback().await.ok();
        None
    }
}

pub async fn get_food_item(pool: &DbPool, id: i64, user: UserId) -> Option<FoodItem> {
    let uid = user.get();
    sqlx::query_as!(
        FoodItem,
        r#"SELECT
            fi.id, fi.name, fi.brand, fi.barcode, fi.calories, fi.protein, fi.carbs,
            fi.fat, fi.fiber, fi.sugar, fi.sodium, fi.saturated_fat, fi.package_size,
            COALESCE(p.custom_portions, '') as "custom_portions!",
            fi.image_url, fi.category, fi.base_name as "base_name!",
            COALESCE(p.is_favourite, 0) as "is_favourite!",
            p.default_portion_g, fi.created_at
        FROM food_items fi
        LEFT JOIN user_food_prefs p ON p.food_item_id = fi.id AND p.user_id = ?
        WHERE fi.id = ?"#,
        uid,
        id
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

#[allow(clippy::too_many_arguments)]
pub async fn update_food_item(
    pool: &DbPool,
    id: i64,
    name: &str,
    brand: &str,
    barcode: Option<&str>,
    calories: f64,
    protein: f64,
    carbs: f64,
    fat: f64,
    fiber: f64,
    sugar: f64,
    sodium: f64,
    saturated_fat: f64,
    package_size: Option<f64>,
    // Sits next to package_size because it names it: the pair is "pack" + 500 g.
    base_name: &str,
    custom_portions: &str,
    image_url: &str,
    category: &str,
    is_favourite: bool,
    default_portion_g: Option<f64>,
    user: UserId,
) {
    let uid = user.get();
    let fav = if is_favourite { 1i64 } else { 0i64 };

    // The nutrition facts are a property of the food and go to the shared row —
    // one person correcting a wrong calorie count fixes it for everyone.
    sqlx::query!(
        "UPDATE food_items SET name = ?, brand = ?, barcode = ?, calories = ?, protein = ?, carbs = ?, fat = ?, fiber = ?, sugar = ?, sodium = ?, saturated_fat = ?, package_size = ?, base_name = ?, image_url = ?, category = ? WHERE id = ?",
        name, brand, barcode, calories, protein, carbs, fat, fiber, sugar, sodium, saturated_fat, package_size, base_name, image_url, category, id
    )
    .execute(pool)
    .await
    .ok();

    // Favourite, usual portion and custom portions are opinions and go to the
    // editor's own row. Upsert rather than update: most foods have no
    // preference row until someone expresses one.
    sqlx::query!(
        "INSERT INTO user_food_prefs (user_id, food_item_id, is_favourite, default_portion_g, custom_portions)
         VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id, food_item_id) DO UPDATE SET
            is_favourite = excluded.is_favourite,
            default_portion_g = excluded.default_portion_g,
            custom_portions = excluded.custom_portions",
        uid, id, fav, default_portion_g, custom_portions
    )
    .execute(pool)
    .await
    .ok();
}

/// Flips *this user's* favourite flag for a food, leaving everyone else's alone.
pub async fn toggle_food_favourite(pool: &DbPool, id: i64, user: UserId) {
    let uid = user.get();
    sqlx::query!(
        "INSERT INTO user_food_prefs (user_id, food_item_id, is_favourite) VALUES (?, ?, 1)
         ON CONFLICT(user_id, food_item_id) DO UPDATE SET is_favourite = 1 - is_favourite",
        uid,
        id
    )
    .execute(pool)
    .await
    .ok();
}

/// This user's logging history for one food — how much of it *they* ate, per day.
///
/// Scoped even though it is addressed by food id rather than entry id: the food
/// is shared, but "when did I last eat this and how much" is not, and an
/// unscoped `SUM(grams)` would quietly total the whole household's intake into
/// one person's history chart.
pub async fn get_item_log_history(
    pool: &DbPool,
    id: i64,
    start: &str,
    end: &str,
    user: UserId,
) -> Vec<(String, f64)> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT date as "date!", SUM(grams) as "grams!: f64" FROM meal_entries
        WHERE food_item_id = ? AND date >= ? AND date <= ? AND user_id = ?
        GROUP BY date ORDER BY date ASC"#,
        id,
        start,
        end,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| (r.date, r.grams))
    .collect()
}

pub async fn get_meal_entries_for_date(
    pool: &DbPool,
    date: &str,
    user: UserId,
) -> Vec<MealEntryWithFood> {
    let uid = user.get();
    // The LEFT JOIN carries the *viewer's* portion preference, not the food's:
    // `default_portion_g` moved to user_food_prefs in migration 020 precisely
    // so two people could disagree about what a usual serving is. A missing
    // row reads as "no opinion", which the basis fallback handles.
    let rows = sqlx::query!(
        r#"SELECT
            me.id as "entry_id!",
            me.food_item_id,
            fi.name as food_name,
            fi.brand as "brand!",
            fi.image_url as "image_url!",
            fi.package_size,
            fi.base_name as "base_name!",
            p.default_portion_g,
            me.grams,
            me.slot as "slot!",
            fi.calories as base_calories,
            fi.protein as base_protein,
            fi.carbs as base_carbs,
            fi.fat as base_fat,
            fi.fiber as base_fiber,
            fi.sugar as base_sugar,
            fi.sodium as base_sodium,
            fi.saturated_fat as base_saturated_fat
        FROM meal_entries me
        JOIN food_items fi ON fi.id = me.food_item_id
        LEFT JOIN user_food_prefs p
               ON p.food_item_id = fi.id AND p.user_id = ?
        WHERE me.date = ? AND me.user_id = ?
        ORDER BY me.created_at ASC"#,
        uid,
        date,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    rows.into_iter()
        .map(|r| {
            let factor = r.grams / 100.0;
            let base_grams = crate::models::basis_grams(r.package_size, r.default_portion_g);
            MealEntryWithFood {
                entry_id: r.entry_id,
                food_item_id: r.food_item_id,
                food_name: r.food_name,
                brand: r.brand,
                image_url: r.image_url,
                base_grams,
                base_name: r.base_name,
                slot: r.slot,
                grams: r.grams,
                calories: r.base_calories * factor,
                protein: r.base_protein * factor,
                carbs: r.base_carbs * factor,
                fat: r.base_fat * factor,
                fiber: r.base_fiber * factor,
                sugar: r.base_sugar * factor,
                sodium: r.base_sodium * factor,
                saturated_fat: r.base_saturated_fat * factor,
            }
        })
        .collect()
}

/// Every food this user has logged, mapped to the grams they last used.
///
/// This is the whole of the design's `last_grams[food_id]`. It is deliberately
/// *not* a column: the entry log already records every amount ever chosen, so a
/// stored copy would be a second source of truth that drifts the first time an
/// entry is edited or deleted.
///
/// One query per render rather than one per row — the Today screen asks about
/// every row it draws, and the day's rows can easily be a dozen foods.
pub async fn get_last_grams_map(
    pool: &DbPool,
    user: UserId,
) -> std::collections::HashMap<i64, f64> {
    let uid = user.get();
    // Bare columns beside MAX() resolve to the max row's values in SQLite, so
    // this picks each food's most recent entry. The tiebreak on id matters:
    // created_at has one-second resolution and logging a saved meal writes
    // several rows inside the same second.
    sqlx::query!(
        r#"SELECT food_item_id as "food_item_id!", grams as "grams!: f64",
                  MAX(created_at || '-' || printf('%012d', id)) as "latest!: String"
           FROM meal_entries
           WHERE user_id = ?
           GROUP BY food_item_id"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| (r.food_item_id, r.grams))
    .collect()
}

/// What this user usually eats at a given slot: their most-*frequent* foods
/// there, with the amount they last took.
///
/// Deliberately not `get_recent_foods` filtered by slot. Most-recent answers
/// "what did I just eat", which is already the log-again chips; this answers
/// "what do I always have at breakfast", and the two disagree exactly when it
/// matters — the morning after a one-off.
///
/// Ties break on recency, so a food eaten five times last year sits below one
/// eaten five times this month.
pub async fn get_usual_for_slot(
    pool: &DbPool,
    slot: &str,
    limit: i64,
    user: UserId,
) -> Vec<crate::models::UsualFood> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT me.food_item_id as "food_item_id!", fi.name as "name!",
                  fi.image_url as "image_url!",
                  fi.protein as "protein!: f64", fi.carbs as "carbs!: f64",
                  fi.fat as "fat!: f64",
                  COUNT(*) as "times!: i64",
                  MAX(me.created_at || '-' || printf('%012d', me.id)) as "latest!: String",
                  me.grams as "last_grams!: f64"
           FROM meal_entries me
           JOIN food_items fi ON fi.id = me.food_item_id
           WHERE me.user_id = ? AND me.slot = ?
           GROUP BY me.food_item_id
           ORDER BY 7 DESC, 8 DESC
           LIMIT ?"#,
        uid,
        slot,
        limit
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| crate::models::UsualFood {
        food_item_id: r.food_item_id,
        name: r.name,
        image_url: r.image_url,
        protein: r.protein,
        carbs: r.carbs,
        fat: r.fat,
        last_grams: r.last_grams,
    })
    .collect()
}

/// Logs a food to a user's day.
///
/// `food_item_id` and the user id are both bare integers on the way in, which
/// is precisely why [`UserId`] is a newtype — transposing them here would file
/// the entry under a user id that happens to be a food id.
pub async fn insert_meal_entry(
    pool: &DbPool,
    food_item_id: i64,
    date: &str,
    grams: f64,
    slot: &str,
    user: UserId,
) -> Result<i64, sqlx::Error> {
    let uid = user.get();
    let id = sqlx::query!(
        "INSERT INTO meal_entries (food_item_id, date, grams, slot, user_id) VALUES (?, ?, ?, ?, ?) RETURNING id",
        food_item_id,
        date,
        grams,
        slot,
        uid
    )
    .fetch_one(pool)
    .await?
    .id;
    id.ok_or(sqlx::Error::RowNotFound)
}

pub async fn get_recent_foods(
    pool: &DbPool,
    limit: i64,
    user: UserId,
) -> Vec<crate::models::RecentFood> {
    let uid = user.get();
    // Bare columns + MAX() in SQLite resolve to the max row's values; the
    // annotated alias can't be referenced by name, so ORDER BY ordinal 5.
    sqlx::query!(
        r#"SELECT me.food_item_id as "food_item_id!", fi.name as "name!",
                  me.grams as "last_grams!: f64", me.slot as "last_slot!",
                  MAX(me.created_at || '-' || printf('%012d', me.id)) as "latest!: String"
        FROM meal_entries me
        JOIN food_items fi ON fi.id = me.food_item_id
        WHERE me.user_id = ?
        GROUP BY me.food_item_id
        ORDER BY 5 DESC
        LIMIT ?"#,
        uid,
        limit
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| crate::models::RecentFood {
        food_item_id: r.food_item_id,
        name: r.name,
        last_grams: r.last_grams,
        last_slot: r.last_slot,
    })
    .collect()
}

pub async fn get_food_item_by_barcode(
    pool: &DbPool,
    barcode: &str,
    user: UserId,
) -> Option<FoodItem> {
    let uid = user.get();
    sqlx::query_as!(
        FoodItem,
        r#"SELECT
            fi.id, fi.name, fi.brand, fi.barcode, fi.calories, fi.protein, fi.carbs,
            fi.fat, fi.fiber, fi.sugar, fi.sodium, fi.saturated_fat, fi.package_size,
            COALESCE(p.custom_portions, '') as "custom_portions!",
            fi.image_url, fi.category, fi.base_name as "base_name!",
            COALESCE(p.is_favourite, 0) as "is_favourite!",
            p.default_portion_g, fi.created_at
        FROM food_items fi
        LEFT JOIN user_food_prefs p ON p.food_item_id = fi.id AND p.user_id = ?
        WHERE fi.barcode = ?"#,
        uid,
        barcode
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

pub async fn upsert_weight(pool: &DbPool, date: &str, kg: f64, user: UserId) {
    let uid = user.get();
    sqlx::query!(
        "INSERT INTO weights (user_id, date, kg) VALUES (?, ?, ?) ON CONFLICT(user_id, date) DO UPDATE SET kg = excluded.kg",
        uid,
        date,
        kg
    )
    .execute(pool)
    .await
    .ok();
}

pub async fn get_weights_since(pool: &DbPool, start: &str, user: UserId) -> Vec<(String, f64)> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT date as "date!", kg as "kg!: f64" FROM weights WHERE date >= ? AND user_id = ? ORDER BY date ASC"#,
        start,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| (r.date, r.kg))
    .collect()
}

pub async fn get_latest_weight(pool: &DbPool, user: UserId) -> Option<(String, f64)> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT date as "date!", kg as "kg!: f64" FROM weights WHERE user_id = ? ORDER BY date DESC LIMIT 1"#,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .map(|r| (r.date, r.kg))
}

// The five aggregates below are the easiest to get wrong: none of them mentions
// an entry id, so an unscoped version reads as a perfectly sensible query and
// silently totals the whole household into one person's charts and streaks.

pub async fn get_protein_by_date_range(
    pool: &DbPool,
    start: &str,
    end: &str,
    user: UserId,
) -> Vec<(String, f64)> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT me.date as "date!", SUM(me.grams / 100.0 * fi.protein) as "protein!: f64"
        FROM meal_entries me JOIN food_items fi ON fi.id = me.food_item_id
        WHERE me.date >= ? AND me.date <= ? AND me.user_id = ?
        GROUP BY me.date ORDER BY me.date ASC"#,
        start,
        end,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| (r.date, r.protein))
    .collect()
}

pub async fn get_logged_dates_desc(pool: &DbPool, limit: i64, user: UserId) -> Vec<String> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT DISTINCT date as "date!" FROM meal_entries WHERE user_id = ? ORDER BY date DESC LIMIT ?"#,
        uid,
        limit
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| r.date)
    .collect()
}

pub async fn get_most_logged_between(
    pool: &DbPool,
    start: &str,
    end: &str,
    limit: i64,
    user: UserId,
) -> Vec<(String, i64)> {
    let uid = user.get();
    // ORDER BY ordinal 2: the annotated count alias can't be named in ORDER BY
    sqlx::query!(
        r#"SELECT fi.name as "name!", COUNT(*) as "n!: i64"
        FROM meal_entries me JOIN food_items fi ON fi.id = me.food_item_id
        WHERE me.date >= ? AND me.date <= ? AND me.user_id = ?
        GROUP BY me.food_item_id ORDER BY 2 DESC, fi.name ASC LIMIT ?"#,
        start,
        end,
        uid,
        limit
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| (r.name, r.n))
    .collect()
}

pub async fn create_recipe_from_slot(
    pool: &DbPool,
    name: &str,
    date: &str,
    slot: &str,
    user: UserId,
) -> Option<i64> {
    let uid = user.get();
    let mut tx = begin_immediate(pool).await.ok()?;
    let rows = sqlx::query!(
        "SELECT food_item_id, grams FROM meal_entries WHERE date = ? AND slot = ? AND user_id = ?",
        date,
        slot,
        uid
    )
    .fetch_all(&mut *tx)
    .await
    .ok()?;
    if rows.is_empty() {
        return None;
    }
    let rid = sqlx::query!(
        "INSERT INTO recipes (name, user_id) VALUES (?, ?) RETURNING id",
        name,
        uid
    )
    .fetch_one(&mut *tx)
    .await
    .ok()?
    .id;
    for r in rows {
        sqlx::query!(
            "INSERT INTO recipe_items (recipe_id, food_item_id, grams) VALUES (?, ?, ?)",
            rid,
            r.food_item_id,
            r.grams
        )
        .execute(&mut *tx)
        .await
        .ok()?;
    }
    tx.commit().await.ok()?;
    Some(rid)
}

pub async fn get_recipes_with_totals(
    pool: &DbPool,
    user: UserId,
) -> Vec<crate::models::RecipeWithTotals> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT r.id as "id!", r.name as "name!",
                  COUNT(ri.id) as "item_count!: i64",
                  COALESCE(SUM(ri.grams / 100.0 * fi.calories), 0) as "total_cal!: f64"
        FROM recipes r
        LEFT JOIN recipe_items ri ON ri.recipe_id = r.id
        LEFT JOIN food_items fi ON fi.id = ri.food_item_id
        WHERE r.user_id = ?
        GROUP BY r.id ORDER BY r.name ASC"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| crate::models::RecipeWithTotals {
        id: r.id,
        name: r.name,
        item_count: r.item_count,
        total_cal: r.total_cal,
    })
    .collect()
}

/// Logs a saved recipe into a day.
///
/// The `r.user_id = ?` in the SELECT is the access check: logging a recipe id
/// belonging to someone else matches no rows and inserts nothing, rather than
/// copying their meal into your day. The new entries are stamped with the
/// logger's id, not the recipe owner's — they are the same person here, but
/// writing it explicitly keeps that true if the ownership rule ever loosens.
/// Logs every item of a saved meal, returning the entry ids it created.
///
/// The ids are the point: a meal is one action to the person tapping it, so its
/// rows must flag together and undo together. `RETURNING` gives them straight
/// from the insert — reading them back afterwards would race a second tab
/// logging the same meal.
pub async fn log_recipe(pool: &DbPool, id: i64, date: &str, slot: &str, user: UserId) -> Vec<i64> {
    let uid = user.get();
    sqlx::query!(
        r#"INSERT INTO meal_entries (food_item_id, date, grams, slot, user_id)
         SELECT ri.food_item_id, ?, ri.grams, ?, ?
         FROM recipe_items ri
         JOIN recipes r ON r.id = ri.recipe_id
         WHERE ri.recipe_id = ? AND r.user_id = ?
         RETURNING id as "id!""#,
        date,
        slot,
        uid,
        id,
        uid
    )
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().map(|r| r.id).collect())
    .unwrap_or_default()
}

/// Creates a saved meal from an explicit list of foods and amounts.
///
/// The sibling of `create_recipe_from_slot`, which can only capture what is
/// already logged. The builder needs to compose a meal you have not eaten yet.
pub async fn create_recipe_from_items(
    pool: &DbPool,
    name: &str,
    items: &[(i64, f64)],
    user: UserId,
) -> Option<i64> {
    if items.is_empty() {
        return None;
    }
    let uid = user.get();
    let mut tx = pool.begin().await.ok()?;
    let rid = sqlx::query!(
        "INSERT INTO recipes (name, user_id) VALUES (?, ?) RETURNING id",
        name,
        uid
    )
    .fetch_one(&mut *tx)
    .await
    .ok()?
    .id;
    for (food_item_id, grams) in items {
        sqlx::query!(
            "INSERT INTO recipe_items (recipe_id, food_item_id, grams) VALUES (?, ?, ?)",
            rid,
            food_item_id,
            grams
        )
        .execute(&mut *tx)
        .await
        .ok()?;
    }
    tx.commit().await.ok()?;
    Some(rid)
}

/// Deletes one of this user's recipes. Someone else's id deletes nothing.
///
/// The child rows go first but are gated on the parent's ownership via
/// `EXISTS` — otherwise passing another user's recipe id would strip its items
/// while leaving the recipe itself standing, which is worse than either
/// deleting it or refusing.
pub async fn delete_recipe(pool: &DbPool, id: i64, user: UserId) -> bool {
    let uid = user.get();
    sqlx::query!(
        "DELETE FROM recipe_items WHERE recipe_id = ?
         AND EXISTS (SELECT 1 FROM recipes r WHERE r.id = ? AND r.user_id = ?)",
        id,
        id,
        uid
    )
    .execute(pool)
    .await
    .ok();
    sqlx::query!("DELETE FROM recipes WHERE id = ? AND user_id = ?", id, uid)
        .execute(pool)
        .await
        .map(|r| r.rows_affected() > 0)
        .unwrap_or(false)
}

/// Copies a day's entries onto another date, within one user's log.
///
/// Scoped on both ends: the `WHERE` picks up only the copier's rows, and the
/// inserted rows carry their id. Unscoped, this was the sharpest of the
/// aggregate-shaped functions — it would have copied *everyone's* meals for
/// that date into one person's day.
pub async fn copy_day_entries(pool: &DbPool, from_date: &str, to_date: &str, user: UserId) -> u64 {
    let uid = user.get();
    sqlx::query!(
        "INSERT INTO meal_entries (food_item_id, date, grams, slot, user_id)
         SELECT food_item_id, ?, grams, slot, ? FROM meal_entries WHERE date = ? AND user_id = ?",
        to_date,
        uid,
        from_date,
        uid
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0)
}

pub async fn get_calories_by_date_range(
    pool: &DbPool,
    start: &str,
    end: &str,
    user: UserId,
) -> Vec<(String, f64)> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT me.date as "date!", SUM(me.grams / 100.0 * fi.calories) as "cal!: f64"
        FROM meal_entries me
        JOIN food_items fi ON fi.id = me.food_item_id
        WHERE me.date >= ? AND me.date <= ? AND me.user_id = ?
        GROUP BY me.date
        ORDER BY me.date ASC"#,
        start,
        end,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| (r.date, r.cal))
    .collect()
}

// The three functions below are addressed by entry id, and entry ids are
// sequential integers. `AND user_id = ?` is not decoration — without it,
// `PUT /api/nutrition/entries/41` edits whoever's entry 41 happens to be, and
// the ids worth trying are the ones either side of your own.
//
// The two mutations report whether they touched anything. The HTMX handlers
// deliberately ignore that and re-render the caller's own day either way: on a
// fragment endpoint a 404 would leave the UI stale after an ordinary double
// click, and the response is the caller's unchanged day regardless, so a probe
// learns nothing from it. The bool is what lets the tests assert the no-op
// actually happened rather than inferring it from a lack of visible change.
// `get_meal_entry` returns `None`, which `entry_edit_form` turns into the same
// 404 an unknown id gets.

pub async fn update_meal_entry(
    pool: &DbPool,
    id: i64,
    grams: f64,
    slot: &str,
    user: UserId,
) -> bool {
    let uid = user.get();
    sqlx::query!(
        "UPDATE meal_entries SET grams = ?, slot = ? WHERE id = ? AND user_id = ?",
        grams,
        slot,
        id,
        uid
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false)
}

pub async fn get_meal_entry(
    pool: &DbPool,
    id: i64,
    user: UserId,
) -> Option<crate::models::MealEntry> {
    let uid = user.get();
    sqlx::query_as!(
        crate::models::MealEntry,
        r#"SELECT id, food_item_id, date, grams, slot as "slot!", created_at FROM meal_entries WHERE id = ? AND user_id = ?"#,
        id,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

pub async fn delete_meal_entry(pool: &DbPool, id: i64, user: UserId) -> bool {
    let uid = user.get();
    sqlx::query!(
        "DELETE FROM meal_entries WHERE id = ? AND user_id = ?",
        id,
        uid
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false)
}

/// This user's macro targets, or the house defaults if they have not set any.
///
/// The fallback is what makes migration 018 safe to ship without seeding a row
/// per user: a new account has no `targets` row and reads the same defaults the
/// single-user version shipped with, rather than zeroes that would divide the
/// progress rings by nothing.
pub async fn get_targets(pool: &DbPool, user: UserId) -> Targets {
    let uid = user.get();
    sqlx::query_as!(Targets,
        r#"SELECT calories as "calories!", protein as "protein!", carbs as "carbs!", fat as "fat!" FROM targets WHERE user_id = ?"#,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(Targets { calories: 2400.0, protein: 165.0, carbs: 260.0, fat: 72.0 })
}

pub async fn set_targets(
    pool: &DbPool,
    calories: f64,
    protein: f64,
    carbs: f64,
    fat: f64,
    user: UserId,
) {
    let uid = user.get();
    sqlx::query!(
        "INSERT INTO targets (user_id, calories, protein, carbs, fat) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET calories = excluded.calories, protein = excluded.protein,
         carbs = excluded.carbs, fat = excluded.fat",
        uid,
        calories,
        protein,
        carbs,
        fat
    )
    .execute(pool)
    .await
    .ok();
}

// ── Drawing tasks ─────────────────────────────────────────────────────────────

/// Filter/sort parameters for the /tasks page. Empty string = "no filter".
/// `sort` is one of: "newest" (default), "oldest", "easiest", "hardest".
pub struct TaskFilters {
    pub subject: String,
    pub difficulty: String,
    pub task_type: String,
    pub sort: String,
}

pub async fn insert_task_image(pool: &DbPool, title: &str, image_url: &str) {
    sqlx::query!(
        "INSERT INTO task_images (title, image_url) VALUES (?, ?)",
        title,
        image_url
    )
    .execute(pool)
    .await
    .expect("failed to insert task image");
}

pub async fn get_task_images(pool: &DbPool) -> Vec<TaskImage> {
    sqlx::query_as!(TaskImage,
        "SELECT id, title, image_url, created_at FROM task_images ORDER BY created_at DESC, id DESC"
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// Deletes a reference image and all tasks attached to it, returning the
/// image URL so the caller can remove the object from S3.
/// Returns Some only after the transaction has committed — the caller
/// deletes the S3 object, which must never happen if the rows survived.
/// (Tasks are deleted explicitly rather than via ON DELETE CASCADE so the
/// behavior doesn't depend on the connection's foreign_keys pragma.)
pub async fn delete_task_image(pool: &DbPool, id: i64) -> Option<String> {
    let mut tx = begin_immediate(pool).await.ok()?;

    let row = sqlx::query!("SELECT image_url FROM task_images WHERE id = ?", id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten()?;

    sqlx::query!("DELETE FROM drawing_tasks WHERE image_id = ?", id)
        .execute(&mut *tx)
        .await
        .ok()?;
    sqlx::query!("DELETE FROM task_images WHERE id = ?", id)
        .execute(&mut *tx)
        .await
        .ok()?;
    tx.commit().await.ok()?;
    Some(row.image_url)
}

/// Returns false if the insert is rejected — e.g. the FK on image_id fails
/// because the reference image was deleted after the form was rendered.
pub async fn insert_drawing_task(
    pool: &DbPool,
    image_id: i64,
    title: &str,
    prompt: &str,
    subject: &str,
    difficulty: &str,
    task_type: &str,
) -> bool {
    sqlx::query!(
        "INSERT INTO drawing_tasks (image_id, title, prompt, subject, difficulty, task_type) VALUES (?, ?, ?, ?, ?, ?)",
        image_id, title, prompt, subject, difficulty, task_type
    )
    .execute(pool)
    .await
    .is_ok()
}

pub async fn delete_drawing_task(pool: &DbPool, id: i64) {
    sqlx::query!("DELETE FROM drawing_tasks WHERE id = ?", id)
        .execute(pool)
        .await
        .ok();
}

/// Sets a task's done state outright rather than flipping it: a click on a
/// card rendered before the last change (a second tab, a restored history
/// snapshot) must not invert what the user meant.
pub async fn set_task_completed(pool: &DbPool, id: i64, completed: bool) {
    sqlx::query!(
        "UPDATE drawing_tasks SET completed = ? WHERE id = ?",
        completed,
        id
    )
    .execute(pool)
    .await
    .ok();
}

pub async fn get_tasks_filtered(pool: &DbPool, f: &TaskFilters) -> Vec<DrawingTaskWithImage> {
    let rows = sqlx::query!(
        r#"SELECT
            dt.id as "id!",
            dt.image_id as "image_id!",
            dt.title as "title!",
            dt.prompt as "prompt!",
            dt.subject as "subject!",
            dt.difficulty as "difficulty!",
            dt.task_type as "task_type!",
            dt.completed as "completed!",
            dt.created_at as "created_at!",
            ti.title as "image_title!",
            ti.image_url as "image_url!"
        FROM drawing_tasks dt
        JOIN task_images ti ON ti.id = dt.image_id
        WHERE (?1 = '' OR dt.subject = ?1)
          AND (?2 = '' OR dt.difficulty = ?2)
          AND (?3 = '' OR dt.task_type = ?3)
        ORDER BY
            CASE WHEN ?4 = 'easiest' THEN
                CASE dt.difficulty WHEN 'easy' THEN 0 WHEN 'medium' THEN 1 WHEN 'hard' THEN 2 ELSE 3 END
            END ASC,
            CASE WHEN ?4 = 'hardest' THEN
                CASE dt.difficulty WHEN 'hard' THEN 0 WHEN 'medium' THEN 1 WHEN 'easy' THEN 2 ELSE 3 END
            END ASC,
            CASE WHEN ?4 = 'oldest' THEN dt.id END ASC,
            dt.id DESC"#,
        f.subject, f.difficulty, f.task_type, f.sort
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    rows.into_iter()
        .map(|r| DrawingTaskWithImage {
            id: r.id,
            image_id: r.image_id,
            title: r.title,
            prompt: r.prompt,
            subject: r.subject,
            difficulty: r.difficulty,
            task_type: r.task_type,
            completed: r.completed != 0,
            created_at: r.created_at,
            image_title: r.image_title,
            image_url: r.image_url,
        })
        .collect()
}

/// Distinct non-empty subjects, for the filter dropdown and admin datalist.
pub async fn get_task_subjects(pool: &DbPool) -> Vec<String> {
    sqlx::query!(
        r#"SELECT DISTINCT subject as "subject!" FROM drawing_tasks WHERE subject != '' ORDER BY subject ASC"#
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| r.subject)
    .collect()
}

/// Distinct non-empty task types, for the filter dropdown and admin datalist.
pub async fn get_task_types(pool: &DbPool) -> Vec<String> {
    sqlx::query!(
        r#"SELECT DISTINCT task_type as "task_type!" FROM drawing_tasks WHERE task_type != '' ORDER BY task_type ASC"#
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| r.task_type)
    .collect()
}

// ── Sorting sessions ──────────────────────────────────────────────────────
//
// Every function here takes a [`UserId`] and puts it in the WHERE clause, for
// the reason spelled out on `UserId` itself: session ids are sequential, so
// the ids worth trying are the ones either side of your own.
//
// The step-state functions are the ones to read twice. `sorting_step_state`
// carries no user_id of its own — ownership lives on the parent session row —
// so each of them re-checks it there with an `EXISTS` sub-select in the same
// statement. Doing the check in SQL rather than as a prior `SELECT` keeps it
// atomic: there is no window between "may I?" and "then do it".

/// Stores a generated sorting plan. `payload` is the whole JSON document;
/// `total_steps` and `total_crates` are its two summary numbers, computed by
/// the caller because only the route layer knows the document's shape.
pub async fn insert_sorting_session(
    pool: &DbPool,
    route_name: &str,
    session_date: &str,
    total_steps: i64,
    total_crates: i64,
    payload: &str,
    user: UserId,
) -> Result<i64, sqlx::Error> {
    let uid = user.get();
    // `RETURNING id` comes back non-null here, unlike `meal_entries` — the
    // column list is otherwise identical, so this is sqlx's nullability
    // inference rather than a schema difference. Taking it as given rather
    // than forcing it with an `id as "id!"` alias keeps the cached query
    // honest about what the database actually said.
    Ok(sqlx::query!(
        "INSERT INTO sorting_sessions (user_id, route_name, session_date, total_steps, total_crates, payload) VALUES (?, ?, ?, ?, ?, ?) RETURNING id",
        uid,
        route_name,
        session_date,
        total_steps,
        total_crates,
        payload
    )
    .fetch_one(pool)
    .await?
    .id)
}

/// This user's sessions, newest route date first, each with how much of its van
/// is loaded. The payload column is deliberately not selected — the list draws a
/// progress bar, not a board.
///
/// The crate count comes from the last action rather than from replaying the
/// log: the client that wrote it had already counted for the screen, and a list
/// of twenty routes is not the place to replay twenty logs. Worst case the
/// number is one action stale, which costs a progress bar and nothing else.
pub async fn list_sorting_sessions(pool: &DbPool, user: UserId) -> Vec<SortingSessionSummary> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT s.id as "id!", s.route_name as "route_name!", s.session_date as "session_date!",
                  s.total_crates as "total_crates!",
                  COALESCE((SELECT a.crates FROM sorting_actions a WHERE a.session_id = s.id
                            ORDER BY a.seq DESC LIMIT 1), 0) as "crates_in!: i64",
                  COALESCE((SELECT COUNT(*) FROM sorting_actions a WHERE a.session_id = s.id), 0) as "actions!: i64"
           FROM sorting_sessions s
           WHERE s.user_id = ?
           ORDER BY s.session_date DESC, s.id DESC"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| SortingSessionSummary {
        id: r.id,
        route_name: r.route_name,
        session_date: r.session_date,
        total_crates: r.total_crates,
        crates_in: r.crates_in,
        actions: r.actions,
    })
    .collect()
}

/// One session, payload and all — or `None` if it is not this user's.
pub async fn get_sorting_session(pool: &DbPool, id: i64, user: UserId) -> Option<SortingSession> {
    let uid = user.get();
    sqlx::query_as!(
        SortingSession,
        r#"SELECT id as "id!", route_name as "route_name!", session_date as "session_date!",
                  total_steps as "total_steps!", total_crates as "total_crates!",
                  payload as "payload!", created_at as "created_at!"
           FROM sorting_sessions WHERE id = ? AND user_id = ?"#,
        id,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Clears the ticks left by the board this route used to have. Nothing writes
/// that table any more — the live board's progress is `sorting_actions` — but a
/// session started before the port still has rows in it, and "start over" should
/// not leave the previous board's morning behind the new one's.
pub async fn reset_sorting_steps(pool: &DbPool, session_id: i64, user: UserId) -> bool {
    if !sorting_session_belongs_to(pool, session_id, user).await {
        return false;
    }
    sqlx::query!(
        "DELETE FROM sorting_step_state WHERE session_id = ?",
        session_id
    )
    .execute(pool)
    .await
    .is_ok()
}

/// Deletes a session and the ticks that hang off it.
///
/// Two statements in one transaction, not a foreign key: the rest of the
/// schema does not use `ON DELETE CASCADE` (SQLite needs
/// `PRAGMA foreign_keys=ON` per connection for it to fire at all, which this
/// pool does not set), so relying on one here would leave orphan rows that
/// nothing notices until step numbers are reused by a later session.
pub async fn delete_sorting_session(pool: &DbPool, id: i64, user: UserId) -> bool {
    let uid = user.get();
    let Ok(mut tx) = pool.begin().await else {
        return false;
    };
    let deleted = sqlx::query!(
        "DELETE FROM sorting_sessions WHERE id = ? AND user_id = ?",
        id,
        uid
    )
    .execute(&mut *tx)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false);

    // Only clear the children once the parent delete has proved ownership —
    // otherwise a guessed id wipes another user's progress without ever
    // touching a row this user owns.
    if deleted {
        let _ = sqlx::query!("DELETE FROM sorting_actions WHERE session_id = ?", id)
            .execute(&mut *tx)
            .await;
        let _ = sqlx::query!("DELETE FROM sorting_step_state WHERE session_id = ?", id)
            .execute(&mut *tx)
            .await;
    }

    if tx.commit().await.is_err() {
        return false;
    }
    deleted
}

// ── The live board's action log ────────────────────────────────────────────
//
// The board is replayed from these rows, so the only property that really
// matters is that appending is idempotent: the tablet queues actions it could
// not send and replays them when the radio returns, and a replay of one that
// already arrived must change nothing. (session_id, seq) is the primary key and
// every insert is OR IGNORE, so it does.

/// Appends one action, or does nothing if that sequence number is already
/// stored. Returns whether the session is this user's — *not* whether a row was
/// written, because a repeat is a success. A tablet that showed an error for a
/// tick that had already landed would teach the driver to tap it again.
pub async fn append_sorting_action(
    pool: &DbPool,
    session_id: i64,
    action: NewSortingAction<'_>,
    user: UserId,
) -> bool {
    if !sorting_session_belongs_to(pool, session_id, user).await {
        return false;
    }
    sqlx::query!(
        "INSERT OR IGNORE INTO sorting_actions (session_id, seq, kind, payload, crates, positions)
         VALUES (?, ?, ?, ?, ?, ?)",
        session_id,
        action.seq,
        action.kind,
        action.payload,
        action.crates,
        action.positions
    )
    .execute(pool)
    .await
    .is_ok()
}

/// Every action on this session, in the order they were taken. Empty for a
/// session that is not this user's — the same answer as one nobody has started,
/// which is what `get_completed_steps` does and for the same reason: a
/// distinguishable "not yours" would confirm the id exists.
pub async fn get_sorting_actions(
    pool: &DbPool,
    session_id: i64,
    user: UserId,
) -> Vec<SortingAction> {
    let uid = user.get();
    sqlx::query_as!(
        SortingAction,
        r#"SELECT a.seq as "seq!: i64", a.kind as "kind!", a.payload as "payload!"
           FROM sorting_actions a
           JOIN sorting_sessions s ON s.id = a.session_id
           WHERE a.session_id = ? AND s.user_id = ?
           ORDER BY a.seq ASC"#,
        session_id,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// Undo: drops every action from `seq` upward. Undoing twice from the same
/// point is a no-op rather than an error, which keeps a retried request honest.
pub async fn truncate_sorting_actions(
    pool: &DbPool,
    session_id: i64,
    seq: i64,
    user: UserId,
) -> bool {
    if !sorting_session_belongs_to(pool, session_id, user).await {
        return false;
    }
    sqlx::query!(
        "DELETE FROM sorting_actions WHERE session_id = ? AND seq >= ?",
        session_id,
        seq
    )
    .execute(pool)
    .await
    .is_ok()
}

/// Clears the whole log — the "start this route again" button. The plan itself
/// is kept; it is the morning's work that is being thrown away, not the
/// document it was planned from.
pub async fn reset_sorting_actions(pool: &DbPool, session_id: i64, user: UserId) -> bool {
    if !sorting_session_belongs_to(pool, session_id, user).await {
        return false;
    }
    sqlx::query!(
        "DELETE FROM sorting_actions WHERE session_id = ?",
        session_id
    )
    .execute(pool)
    .await
    .is_ok()
}

// ── The driver's loading rules ─────────────────────────────────────────────

/// This user's saved rules, as the JSON the board wrote. `None` means they have
/// never changed one, which is not the same as an empty object and must not be
/// flattened into it: only deviations are stored, so no row at all is how a
/// later change to a default reaches somebody who never touched it.
pub async fn get_sorting_rules(pool: &DbPool, user: UserId) -> Option<String> {
    let uid = user.get();
    sqlx::query_scalar!(
        r#"SELECT payload as "payload!" FROM sorting_rules WHERE user_id = ?"#,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Saves the rules, or deletes the row when there is nothing to save. Restoring
/// defaults must remove the row rather than store today's defaults, or the
/// driver is pinned to this build's numbers for as long as the account lasts.
pub async fn save_sorting_rules(pool: &DbPool, user: UserId, payload: Option<&str>) -> bool {
    let uid = user.get();
    match payload {
        Some(text) => sqlx::query!(
            "INSERT INTO sorting_rules (user_id, payload, updated_at)
             VALUES (?, ?, datetime('now'))
             ON CONFLICT(user_id) DO UPDATE SET payload = excluded.payload,
                                                updated_at = excluded.updated_at",
            uid,
            text
        )
        .execute(pool)
        .await
        .is_ok(),
        None => sqlx::query!("DELETE FROM sorting_rules WHERE user_id = ?", uid)
            .execute(pool)
            .await
            .is_ok(),
    }
}

/// Whether this session exists and is this user's. The ownership check every
/// write to the log shares, kept in one place so there is one definition of
/// "yours" rather than four that can drift.
async fn sorting_session_belongs_to(pool: &DbPool, session_id: i64, user: UserId) -> bool {
    let uid = user.get();
    sqlx::query_scalar!(
        r#"SELECT COUNT(*) as "n!: i64" FROM sorting_sessions WHERE id = ? AND user_id = ?"#,
        session_id,
        uid
    )
    .fetch_one(pool)
    .await
    .map(|n| n > 0)
    .unwrap_or(false)
}

// ── Blueprints ─────────────────────────────────────────────────────────────
//
// Projects carry the user id; plans reach it through their project. Every
// query that touches a plan joins or sub-selects through `blueprint_projects`
// in the same statement, so "is this yours?" and "then do it" are one step,
// and an id that is not yours behaves exactly like one that does not exist.

fn is_unique_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .is_some_and(|d| d.is_unique_violation())
}

/// This user's projects by name, each with its plan count.
pub async fn list_blueprint_projects(pool: &DbPool, user: UserId) -> Vec<BlueprintProject> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT p.id as "id!", p.name as "name!",
                  (SELECT COUNT(*) FROM blueprint_plans pl WHERE pl.project_id = p.id) as "plans!: i64"
           FROM blueprint_projects p
           WHERE p.user_id = ?
           ORDER BY p.name"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| BlueprintProject {
        id: r.id,
        name: r.name,
        plans: r.plans,
    })
    .collect()
}

/// Every plan in every one of this user's projects, by name. The rail lists
/// them all, so it is one query rather than one per project.
pub async fn list_blueprint_plans(pool: &DbPool, user: UserId) -> Vec<BlueprintPlanSummary> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT pl.id as "id!", pl.project_id as "project_id!", pl.name as "name!",
                  pl.rev as "rev!", pl.updated_at as "updated_at!"
           FROM blueprint_plans pl
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE p.user_id = ?
           ORDER BY pl.name"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| BlueprintPlanSummary {
        id: r.id,
        project_id: r.project_id,
        name: r.name,
        rev: r.rev,
        updated_at: r.updated_at,
    })
    .collect()
}

pub async fn get_blueprint_project(
    pool: &DbPool,
    id: i64,
    user: UserId,
) -> Option<BlueprintProject> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT p.id as "id!", p.name as "name!",
                  (SELECT COUNT(*) FROM blueprint_plans pl WHERE pl.project_id = p.id) as "plans!: i64"
           FROM blueprint_projects p
           WHERE p.id = ? AND p.user_id = ?"#,
        id,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .map(|r| BlueprintProject {
        id: r.id,
        name: r.name,
        plans: r.plans,
    })
}

/// Creates a project. `Taken` if this user already has one of that name.
pub async fn create_blueprint_project(
    pool: &DbPool,
    user: UserId,
    name: &str,
) -> BlueprintNameOutcome {
    let uid = user.get();
    match sqlx::query!(
        r#"INSERT INTO blueprint_projects (user_id, name) VALUES (?, ?) RETURNING id as "id!""#,
        uid,
        name
    )
    .fetch_one(pool)
    .await
    {
        Ok(r) => BlueprintNameOutcome::Done(r.id),
        Err(e) if is_unique_violation(&e) => BlueprintNameOutcome::Taken,
        Err(e) => {
            tracing::error!("create_blueprint_project: {e}");
            BlueprintNameOutcome::Missing
        }
    }
}

pub async fn rename_blueprint_project(
    pool: &DbPool,
    id: i64,
    user: UserId,
    name: &str,
) -> BlueprintNameOutcome {
    let uid = user.get();
    match sqlx::query!(
        "UPDATE blueprint_projects SET name = ? WHERE id = ? AND user_id = ?",
        name,
        id,
        uid
    )
    .execute(pool)
    .await
    {
        Ok(r) if r.rows_affected() > 0 => BlueprintNameOutcome::Done(id),
        Ok(_) => BlueprintNameOutcome::Missing,
        Err(e) if is_unique_violation(&e) => BlueprintNameOutcome::Taken,
        Err(e) => {
            tracing::error!("rename_blueprint_project: {e}");
            BlueprintNameOutcome::Missing
        }
    }
}

/// Deletes a project, every plan in it and every revision of those plans, in
/// one transaction. The plans and revisions go only once the project's own
/// delete has proved it is this user's, so a guessed id never touches
/// anyone's plans.
pub async fn delete_blueprint_project(pool: &DbPool, id: i64, user: UserId) -> bool {
    let uid = user.get();
    let Ok(mut tx) = pool.begin().await else {
        return false;
    };
    let deleted = sqlx::query!(
        "DELETE FROM blueprint_projects WHERE id = ? AND user_id = ?",
        id,
        uid
    )
    .execute(&mut *tx)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false);
    if deleted {
        // Revisions first: they are found through the plans about to go.
        let revisions = sqlx::query!(
            "DELETE FROM blueprint_revisions
             WHERE plan_id IN (SELECT id FROM blueprint_plans WHERE project_id = ?)",
            id
        )
        .execute(&mut *tx)
        .await;
        let plans = sqlx::query!("DELETE FROM blueprint_plans WHERE project_id = ?", id)
            .execute(&mut *tx)
            .await;
        if revisions.is_err() || plans.is_err() {
            return false; // dropping the transaction rolls the project back too
        }
    }
    tx.commit().await.is_ok() && deleted
}

/// One plan, payload and all, if it is in this project and the project is
/// this user's. A plan id under the wrong project is `None`, like a missing one.
pub async fn get_blueprint_plan(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
) -> Option<BlueprintPlan> {
    try_get_blueprint_plan(pool, project_id, plan_id, user)
        .await
        .unwrap_or_else(|e| {
            tracing::error!("get_blueprint_plan: {e}");
            None
        })
}

/// [`get_blueprint_plan`], with a database error kept apart from "no such
/// plan", for the routes that answer the two differently (`503` and `404`).
pub async fn try_get_blueprint_plan(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
) -> Result<Option<BlueprintPlan>, sqlx::Error> {
    let uid = user.get();
    Ok(sqlx::query!(
        r#"SELECT pl.name as "name!", pl.payload as "payload!", pl.rev as "rev!"
           FROM blueprint_plans pl
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE pl.id = ? AND pl.project_id = ? AND p.user_id = ?"#,
        plan_id,
        project_id,
        uid
    )
    .fetch_optional(pool)
    .await?
    .map(|r| BlueprintPlan {
        name: r.name,
        payload: r.payload,
        rev: r.rev,
    }))
}

/// Creates a plan in one of this user's projects, at rev 1, with its first
/// revision in the same transaction. `Missing` if the project is not theirs:
/// the ownership check is part of the INSERT.
pub async fn create_blueprint_plan(
    pool: &DbPool,
    project_id: i64,
    user: UserId,
    name: &str,
    payload: &str,
) -> BlueprintNameOutcome {
    let uid = user.get();
    let failed = |e: sqlx::Error| {
        if is_unique_violation(&e) {
            return BlueprintNameOutcome::Taken;
        }
        tracing::error!("create_blueprint_plan: {e}");
        BlueprintNameOutcome::Missing
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return failed(e),
    };
    let created = sqlx::query!(
        r#"INSERT INTO blueprint_plans (project_id, name, payload)
           SELECT ?, ?, ?
           WHERE EXISTS (SELECT 1 FROM blueprint_projects WHERE id = ? AND user_id = ?)
           RETURNING id as "id!""#,
        project_id,
        name,
        payload,
        project_id,
        uid
    )
    .fetch_optional(&mut *tx)
    .await;
    let id = match created {
        Ok(Some(r)) => r.id,
        Ok(None) => return BlueprintNameOutcome::Missing,
        Err(e) => return failed(e),
    };
    if let Err(e) =
        write_blueprint_revision(&mut tx, id, 1, payload, &BlueprintAuthor::Browser).await
    {
        return failed(e); // dropping the transaction takes the plan back too
    }
    match tx.commit().await {
        Ok(()) => BlueprintNameOutcome::Done(id),
        Err(e) => failed(e),
    }
}

/// Renames a plan. The document and its rev are untouched: a plan's name is
/// not part of what it says.
pub async fn rename_blueprint_plan(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
    name: &str,
) -> BlueprintNameOutcome {
    let uid = user.get();
    match sqlx::query!(
        "UPDATE blueprint_plans SET name = ?
         WHERE id = ? AND project_id = ?
           AND project_id IN (SELECT id FROM blueprint_projects WHERE user_id = ?)",
        name,
        plan_id,
        project_id,
        uid
    )
    .execute(pool)
    .await
    {
        Ok(r) if r.rows_affected() > 0 => BlueprintNameOutcome::Done(plan_id),
        Ok(_) => BlueprintNameOutcome::Missing,
        Err(e) if is_unique_violation(&e) => BlueprintNameOutcome::Taken,
        Err(e) => {
            tracing::error!("rename_blueprint_plan: {e}");
            BlueprintNameOutcome::Missing
        }
    }
}

/// Deletes a plan and its revisions in one transaction. The revisions go
/// only once the plan's own delete has proved it is this user's.
pub async fn delete_blueprint_plan(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
) -> bool {
    let uid = user.get();
    let Ok(mut tx) = pool.begin().await else {
        return false;
    };
    let deleted = sqlx::query!(
        "DELETE FROM blueprint_plans
         WHERE id = ? AND project_id = ?
           AND project_id IN (SELECT id FROM blueprint_projects WHERE user_id = ?)",
        plan_id,
        project_id,
        uid
    )
    .execute(&mut *tx)
    .await
    .map(|r| r.rows_affected() > 0)
    .unwrap_or(false);
    if deleted
        && sqlx::query!("DELETE FROM blueprint_revisions WHERE plan_id = ?", plan_id)
            .execute(&mut *tx)
            .await
            .is_err()
    {
        return false; // dropping the transaction rolls the plan back too
    }
    tx.commit().await.is_ok() && deleted
}

/// Saves a plan's document if, and only if, it is still at `if_rev`, and
/// records the save as a revision by `author`.
///
/// One compare-and-set UPDATE: the rev check, the ownership check and the
/// write are a single statement, so two saves that both started from rev 14
/// cannot both land. The loser changes nothing and learns the rev that beat
/// it. Never read-then-write here; that is last-write-wins with extra steps.
///
/// The revision is written in the same transaction, after the UPDATE has
/// landed. The UPDATE is the transaction's first statement, so it is what
/// takes the write lock: nobody else writes this plan between it and the
/// revision. A save that lands has exactly one revision at its rev; a stale
/// save, or one whose revision cannot be written, leaves nothing behind.
pub async fn save_blueprint_plan(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
    payload: &str,
    if_rev: i64,
    author: &BlueprintAuthor,
) -> BlueprintSaveOutcome {
    let uid = user.get();
    let failed = |e: sqlx::Error| {
        tracing::error!("save_blueprint_plan: {e}");
        BlueprintSaveOutcome::Failed
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(e) => return failed(e),
    };
    let saved = sqlx::query!(
        r#"UPDATE blueprint_plans
           SET payload = ?, rev = rev + 1, updated_at = datetime('now')
           WHERE id = ? AND project_id = ? AND rev = ?
             AND project_id IN (SELECT id FROM blueprint_projects WHERE user_id = ?)
           RETURNING rev as "rev!""#,
        payload,
        plan_id,
        project_id,
        if_rev,
        uid
    )
    .fetch_optional(&mut *tx)
    .await;
    match saved {
        Ok(Some(r)) => {
            if let Err(e) = write_blueprint_revision(&mut tx, plan_id, r.rev, payload, author).await
            {
                return failed(e); // dropping the transaction undoes the save
            }
            match tx.commit().await {
                Ok(()) => BlueprintSaveOutcome::Saved(r.rev),
                Err(e) => failed(e),
            }
        }
        Ok(None) => {
            // Nothing was written. Let go of the transaction before reading
            // the rev that beat this save.
            drop(tx);
            match try_get_blueprint_plan(pool, project_id, plan_id, user).await {
                Ok(Some(plan)) => BlueprintSaveOutcome::Stale(plan.rev),
                Ok(None) => BlueprintSaveOutcome::Missing,
                Err(e) => failed(e),
            }
        }
        Err(e) => failed(e),
    }
}

// ── Blueprints: revisions (migration 027) ──────────────────────────────────
//
// Every accepted write of a plan is kept: who wrote it, the document as it
// then stood, and its counts. The only writer of this table is
// `write_blueprint_revision`, and it is only ever called inside the
// transaction of the write it records.

/// How long a run of browser saves may pause and still be one revision. An
/// SQLite `datetime()` modifier, compared against the row's last save.
const BLUEPRINT_RUN_GAP: &str = "-10 minutes";

/// The counts the History tab shows, or `None` for a payload that is not a
/// readable plan. The routes validate before they save, so `None` is a row
/// written some other way; it is stored as NULL and counted again on read.
fn blueprint_counts(payload: &str) -> Option<Summary> {
    blueprint_doc::parse(payload)
        .ok()
        .map(|doc| blueprint_doc::summarize(&doc))
}

/// Records one landed write as a revision. Must run inside the transaction
/// that wrote `payload` to the plan at `rev`.
///
/// A browser save moves the plan's newest revision forward instead of adding
/// a row, if that revision is also the browser's and was last saved within
/// [`BLUEPRINT_RUN_GAP`]: the editor autosaves after every edit, and a row
/// per autosave would be hundreds a session. An AI write and a revert always
/// insert, and because the run only ever continues the NEWEST row, either of
/// them ends the browser's run as well.
async fn write_blueprint_revision(
    tx: &mut sqlx::SqliteConnection,
    plan_id: i64,
    rev: i64,
    payload: &str,
    author: &BlueprintAuthor,
) -> Result<(), sqlx::Error> {
    let counts = blueprint_counts(payload);
    let nodes = counts.map(|c| c.nodes as i64);
    let wires = counts.map(|c| c.wires as i64);
    let dangling = counts.map(|c| c.dangling as i64);
    let mismatches = counts.map(|c| c.mismatch as i64);

    if *author == BlueprintAuthor::Browser {
        let continued = sqlx::query!(
            "UPDATE blueprint_revisions
             SET rev = ?, payload = ?, nodes = ?, wires = ?, dangling = ?, mismatches = ?,
                 updated_at = datetime('now')
             WHERE plan_id = ? AND author = 'browser'
               AND updated_at >= datetime('now', ?)
               AND rev = (SELECT MAX(rev) FROM blueprint_revisions WHERE plan_id = ?)",
            rev,
            payload,
            nodes,
            wires,
            dangling,
            mismatches,
            plan_id,
            BLUEPRINT_RUN_GAP,
            plan_id
        )
        .execute(&mut *tx)
        .await?;
        if continued.rows_affected() > 0 {
            return Ok(());
        }
    }

    let kind = author.kind();
    let (token_id, token_label, reverted_rev) = match author {
        BlueprintAuthor::Browser => (None, None, None),
        BlueprintAuthor::Token { id, label } => (Some(*id), Some(label.as_str()), None),
        BlueprintAuthor::Revert { of_rev } => (None, None, Some(*of_rev)),
    };
    sqlx::query!(
        "INSERT INTO blueprint_revisions
            (plan_id, rev, payload, author, token_id, token_label, reverted_rev,
             nodes, wires, dangling, mismatches)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        plan_id,
        rev,
        payload,
        kind,
        token_id,
        token_label,
        reverted_rev,
        nodes,
        wires,
        dangling,
        mismatches
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// A plan's history, newest first, without the payloads. Empty for a plan
/// that is not in this project or not this user's.
///
/// A row whose counts are NULL was written by plain SQL (migration 027's
/// backfill, the seed script). Its payload is read here, for that row only,
/// and counted.
pub async fn list_blueprint_revisions(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
) -> Vec<BlueprintRevision> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT r.rev as "rev!", r.author as "author!", r.token_id, r.token_label,
                  r.reverted_rev, r.nodes, r.wires, r.dangling, r.mismatches,
                  CASE WHEN r.nodes IS NULL THEN r.payload END as "uncounted: String",
                  r.created_at as "created_at!", r.updated_at as "updated_at!"
           FROM blueprint_revisions r
           JOIN blueprint_plans pl ON pl.id = r.plan_id
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE r.plan_id = ? AND pl.project_id = ? AND p.user_id = ?
           ORDER BY r.rev DESC"#,
        plan_id,
        project_id,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| {
        let summary = match (r.nodes, r.wires, r.dangling, r.mismatches) {
            (Some(nodes), Some(wires), Some(dangling), Some(mismatches)) => Summary {
                nodes: nodes as usize,
                wires: wires as usize,
                dangling: dangling as usize,
                mismatch: mismatches as usize,
            },
            _ => r
                .uncounted
                .as_deref()
                .and_then(blueprint_counts)
                .unwrap_or_default(),
        };
        BlueprintRevision {
            rev: r.rev,
            author: BlueprintAuthor::from_row(&r.author, r.token_id, r.token_label, r.reverted_rev),
            summary,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    })
    .collect()
}

/// The document one revision holds, for a revert. `None` unless the plan is
/// in this project, the project is this user's, and the plan has a revision
/// at exactly that rev.
pub async fn get_blueprint_revision_payload(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
    rev: i64,
) -> Result<Option<String>, sqlx::Error> {
    let uid = user.get();
    sqlx::query_scalar!(
        r#"SELECT r.payload as "payload!"
           FROM blueprint_revisions r
           JOIN blueprint_plans pl ON pl.id = r.plan_id
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE r.plan_id = ? AND r.rev = ? AND pl.project_id = ? AND p.user_id = ?"#,
        plan_id,
        rev,
        project_id,
        uid
    )
    .fetch_optional(pool)
    .await
}

/// Who wrote the plan's newest revision: the `by` of the `/rev` answer and of
/// a refused save. `None` for a plan that is not this user's.
pub async fn latest_blueprint_author(
    pool: &DbPool,
    project_id: i64,
    plan_id: i64,
    user: UserId,
) -> Option<BlueprintAuthor> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT r.author as "author!", r.token_id, r.token_label, r.reverted_rev
           FROM blueprint_revisions r
           JOIN blueprint_plans pl ON pl.id = r.plan_id
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE r.plan_id = ? AND pl.project_id = ? AND p.user_id = ?
           ORDER BY r.rev DESC
           LIMIT 1"#,
        plan_id,
        project_id,
        uid
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .map(|r| BlueprintAuthor::from_row(&r.author, r.token_id, r.token_label, r.reverted_rev))
}

// ── Blueprints: AI tokens (migration 026) ──────────────────────────────────
//
// A token is stored as its SHA-256 only, and looked up by that hash. The
// functions here never see the token itself; `crate::blueprint_token` mints
// and hashes it.

/// Stores a newly minted token. `None` if the token is scoped to a plan that
/// is not this user's: that check is part of the INSERT, so a hand-made form
/// cannot scope a token to an id it guessed.
pub async fn create_blueprint_token(
    pool: &DbPool,
    user: UserId,
    label: &str,
    prefix: &str,
    token_hash: &str,
    scope: TokenScope,
    reach: PlanReach,
) -> Result<Option<i64>, sqlx::Error> {
    let uid = user.get();
    let scope = scope.as_str();
    let plan_id = reach.only();
    // In a transaction committed here, not autocommit: sqlx hands back a
    // RETURNING row before the statement is reset, and an autocommit insert
    // commits in that reset, whose error is thrown away. The token is shown
    // once, so it is shown only for a row known to be stored.
    let mut tx = pool.begin().await?;
    let id = sqlx::query_scalar!(
        r#"INSERT INTO blueprint_tokens (user_id, label, prefix, token_hash, scope, plan_id)
           SELECT ?, ?, ?, ?, ?, ?
           WHERE ? IS NULL OR EXISTS (
               SELECT 1 FROM blueprint_plans pl
               JOIN blueprint_projects p ON p.id = pl.project_id
               WHERE pl.id = ? AND p.user_id = ?)
           RETURNING id as "id!""#,
        uid,
        label,
        prefix,
        token_hash,
        scope,
        plan_id,
        plan_id,
        plan_id,
        uid
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// This user's tokens for the panel: live ones first, newest first. A token
/// scoped to one plan carries that plan's names, or none if the plan is gone.
pub async fn list_blueprint_tokens(pool: &DbPool, user: UserId) -> Vec<BlueprintTokenRow> {
    let uid = user.get();
    sqlx::query!(
        r#"SELECT t.id as "id!", t.label as "label!", t.prefix as "prefix!",
                  t.scope as "scope!", t.plan_id as "plan_id?",
                  t.created_at as "created_at!", t.last_used_at as "last_used_at?",
                  t.revoked_at as "revoked_at?",
                  p.name as "project_name?", pl.name as "plan_name?"
           FROM blueprint_tokens t
           LEFT JOIN blueprint_plans pl ON pl.id = t.plan_id
           LEFT JOIN blueprint_projects p ON p.id = pl.project_id AND p.user_id = t.user_id
           WHERE t.user_id = ?
           ORDER BY (t.revoked_at IS NOT NULL), t.id DESC"#,
        uid
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|r| BlueprintTokenRow {
        id: r.id,
        label: r.label,
        prefix: r.prefix,
        scope: TokenScope::from_row(&r.scope),
        plan_id: r.plan_id,
        plan_name: r
            .project_name
            .zip(r.plan_name)
            .map(|(project, plan)| format!("{project} / {plan}")),
        created_at: r.created_at,
        last_used_at: r.last_used_at,
        revoked_at: r.revoked_at,
    })
    .collect()
}

/// Revokes one of this user's tokens. The row is kept, so the panel can still
/// name it. `false` only if there is no such token for this user; revoking
/// twice keeps the first time.
pub async fn revoke_blueprint_token(
    pool: &DbPool,
    id: i64,
    user: UserId,
) -> Result<bool, sqlx::Error> {
    let uid = user.get();
    sqlx::query!(
        "UPDATE blueprint_tokens
         SET revoked_at = COALESCE(revoked_at, datetime('now'))
         WHERE id = ? AND user_id = ?",
        id,
        uid
    )
    .execute(pool)
    .await
    .map(|r| r.rows_affected() > 0)
}

/// Looks a live token up by its hash. A read: an AI's request, a read or a
/// write, never takes SQLite's write lock to be let in.
///
/// `Ok(Some)` only for a token that is not revoked **and whose user is still
/// the owner**: the `is_owner` check is in the same `WHERE`, so a token
/// cannot outlive its owner's flag. `Err` is the database failing to answer,
/// which the extractor answers `503`, never the `401` that means "revoked".
///
/// `last_used_at` is then written by [`touch_blueprint_token`], at most once
/// a minute per token, best-effort and in a task of its own that the request
/// does not wait for, so the panel's "last used" is right to the minute.
pub async fn use_blueprint_token(
    pool: &DbPool,
    token_hash: &str,
) -> Result<Option<BlueprintTokenAuth>, sqlx::Error> {
    let found = sqlx::query!(
        r#"SELECT id as "id!", user_id as "user_id!", label as "label!",
                  scope as "scope!", plan_id as "plan_id?",
                  (last_used_at IS NULL OR last_used_at < datetime('now', '-1 minute'))
                      as "stale!: bool"
           FROM blueprint_tokens
           WHERE token_hash = ? AND revoked_at IS NULL
             AND user_id IN (SELECT id FROM users WHERE is_owner = 1)"#,
        token_hash
    )
    .fetch_optional(pool)
    .await
    .inspect_err(|e| tracing::error!("use_blueprint_token: {e}"))?;
    let Some(r) = found else {
        return Ok(None);
    };
    if r.stale {
        // Not awaited: a touch that waits for a busy database must not hold
        // the request it belongs to (up to the busy timeout, every time,
        // since a failed touch stays due). And one at a time: each touch
        // holds a pooled connection while it waits, so a touch per request
        // would fill the pool and stall every page. A token skipped here is
        // still due, and the next request touches it.
        if let Some(guard) = TouchGuard::try_start() {
            let (pool, id) = (pool.clone(), r.id);
            tokio::spawn(async move {
                touch_blueprint_token(&pool, id).await;
                drop(guard);
            });
        }
    }
    Ok(Some(BlueprintTokenAuth {
        id: r.id,
        user_id: r.user_id,
        label: r.label,
        scope: TokenScope::from_row(&r.scope),
        reach: PlanReach::from_row(r.plan_id),
    }))
}

/// Whether a token touch is out. At most one at a time, process-wide.
static TOUCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The one touch allowed out; dropping it lets the next one start.
struct TouchGuard;

impl TouchGuard {
    fn try_start() -> Option<TouchGuard> {
        use std::sync::atomic::Ordering;
        TOUCHING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| TouchGuard)
    }
}

impl Drop for TouchGuard {
    fn drop(&mut self) {
        TOUCHING.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Marks a token used now. Best-effort: a failure is logged and the request
/// it belongs to goes on, since "last used" is a convenience on the panel,
/// not a gate.
async fn touch_blueprint_token(pool: &DbPool, id: i64) {
    if let Err(e) = sqlx::query!(
        "UPDATE blueprint_tokens SET last_used_at = datetime('now')
         WHERE id = ? AND revoked_at IS NULL",
        id
    )
    .execute(pool)
    .await
    {
        tracing::warn!("touch_blueprint_token: {e}");
    }
}

// ── Blueprints: what the AI routes read ────────────────────────────────────
//
// The AI addresses projects and plans by name. Each function takes the
// owner's id *and* the token's reach, and both are in the WHERE: a plan the
// token does not reach is not returned, exactly like one that does not exist.

/// The names of the projects this reach covers, by name: every one of the
/// user's for a token for every plan, empty ones included, and for a token
/// for one plan only the project that plan is in (none once it is gone).
pub async fn list_blueprint_projects_reached(
    pool: &DbPool,
    user: UserId,
    reach: PlanReach,
) -> Result<Vec<String>, sqlx::Error> {
    let uid = user.get();
    let only = reach.only();
    sqlx::query_scalar!(
        r#"SELECT p.name as "name!"
           FROM blueprint_projects p
           WHERE p.user_id = ?
             AND (? IS NULL OR p.id IN (SELECT pl.project_id FROM blueprint_plans pl WHERE pl.id = ?))
           ORDER BY p.name"#,
        uid,
        only,
        only
    )
    .fetch_all(pool)
    .await
}

/// Every plan this reach covers, across the user's projects, by project name
/// then plan name. No payloads: this is the index.
pub async fn list_blueprint_plans_reached(
    pool: &DbPool,
    user: UserId,
    reach: PlanReach,
) -> Result<Vec<BlueprintReachedPlan>, sqlx::Error> {
    let uid = user.get();
    let only = reach.only();
    Ok(sqlx::query!(
        r#"SELECT p.name as "project!", pl.name as "name!", pl.rev as "rev!"
           FROM blueprint_plans pl
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE p.user_id = ? AND (? IS NULL OR pl.id = ?)
           ORDER BY p.name, pl.name"#,
        uid,
        only,
        only
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| BlueprintReachedPlan {
        project: r.project,
        name: r.name,
        rev: r.rev,
    })
    .collect())
}

/// The plans of the project with this name that the reach covers, payloads
/// and all, by plan name: the project's outline.
pub async fn list_blueprint_plans_by_name(
    pool: &DbPool,
    user: UserId,
    project: &str,
    reach: PlanReach,
) -> Result<Vec<BlueprintNamedPlan>, sqlx::Error> {
    let uid = user.get();
    let only = reach.only();
    Ok(sqlx::query!(
        r#"SELECT pl.project_id as "project_id!", pl.id as "plan_id!", pl.name as "name!",
                  pl.payload as "payload!", pl.rev as "rev!"
           FROM blueprint_plans pl
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE p.user_id = ? AND p.name = ? AND (? IS NULL OR pl.id = ?)
           ORDER BY pl.name"#,
        uid,
        project,
        only,
        only
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| BlueprintNamedPlan {
        project_id: r.project_id,
        plan_id: r.plan_id,
        name: r.name,
        payload: r.payload,
        rev: r.rev,
    })
    .collect())
}

/// One plan by its project's name and its own, if the reach covers it.
pub async fn get_blueprint_plan_by_name(
    pool: &DbPool,
    user: UserId,
    project: &str,
    plan: &str,
    reach: PlanReach,
) -> Result<Option<BlueprintNamedPlan>, sqlx::Error> {
    let uid = user.get();
    let only = reach.only();
    Ok(sqlx::query!(
        r#"SELECT pl.project_id as "project_id!", pl.id as "plan_id!", pl.name as "name!",
                  pl.payload as "payload!", pl.rev as "rev!"
           FROM blueprint_plans pl
           JOIN blueprint_projects p ON p.id = pl.project_id
           WHERE p.user_id = ? AND p.name = ? AND pl.name = ? AND (? IS NULL OR pl.id = ?)"#,
        uid,
        project,
        plan,
        only,
        only
    )
    .fetch_optional(pool)
    .await?
    .map(|r| BlueprintNamedPlan {
        project_id: r.project_id,
        plan_id: r.plan_id,
        name: r.name,
        payload: r.payload,
        rev: r.rev,
    }))
}

#[cfg(test)]
mod tests {
    /// The seeded owner. Every pre-multi-user test is written from their
    /// point of view, so they keep asserting exactly what they asserted before.
    const OWNER: UserId = UserId(1);

    use super::*;

    /// Creates a second account and returns its [`UserId`].
    async fn other_user(pool: &DbPool, name: &str) -> UserId {
        let id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO users (name, is_owner, is_admin) VALUES (?, 0, 0) RETURNING id",
        )
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
        UserId(id)
    }

    /// Adds a food to the shared catalog, returning its id.
    async fn seed_food(pool: &DbPool, name: &str, cal: f64, protein: f64, by: UserId) -> i64 {
        insert_food_item(
            pool, name, "Generic", None, cal, protein, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, None, "", "",
            "", by,
        )
        .await
        .id
    }

    async fn test_pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        run_migrations(&pool).await;
        pool
    }

    #[tokio::test]
    async fn test_insert_and_get_post() {
        let pool = test_pool().await;
        let post = insert_post(
            &pool,
            "test caption",
            "https://example.com/img.jpg",
            "",
            "",
            crate::models::PostFormat::Single.as_str(),
            0,
            0,
            0,
            crate::models::Visibility::Public,
        )
        .await;
        assert_eq!(post.caption, "test caption");
        let posts = get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin).await;
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].id, post.id);
    }

    #[tokio::test]
    async fn test_delete_post() {
        let pool = test_pool().await;
        let post = insert_post(
            &pool,
            "to delete",
            "https://example.com/img.jpg",
            "https://example.com/img-webp.webp",
            "https://example.com/img-avif.avif",
            crate::models::PostFormat::Single.as_str(),
            0,
            0,
            0,
            crate::models::Visibility::Public,
        )
        .await;
        let urls = delete_post_and_get_urls(&pool, post.id).await;
        assert!(urls.is_some());
        let urls = urls.unwrap();
        assert_eq!(urls.image_url, "https://example.com/img.jpg");
        assert_eq!(urls.webp_url, "https://example.com/img-webp.webp");
        assert_eq!(urls.avif_url, "https://example.com/img-avif.avif");
        assert!(
            get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn test_session_lifecycle() {
        let pool = test_pool().await;
        let id = "test-session-id";
        create_session(&pool, id, "2099-01-01T00:00:00", 1).await;
        assert!(get_session(&pool, id).await.is_some());
        delete_session(&pool, id).await;
        assert!(get_session(&pool, id).await.is_none());
    }

    #[tokio::test]
    async fn test_expired_session_rejected() {
        let pool = test_pool().await;
        create_session(&pool, "expired-id", "2000-01-01T00:00:00", 1).await;
        assert!(get_session(&pool, "expired-id").await.is_none());
    }

    // ── Accounts (pack 3) ────────────────────────────────────────────────────

    /// The owner cannot be demoted or deleted — by the management page, or by
    /// anything else.
    ///
    /// The template hides the controls, but that is a courtesy. The rule is
    /// `AND is_owner = 0` on every destructive statement, which is what still
    /// holds when the request is hand-made. Losing this means losing the only
    /// account that can grant admin.
    #[tokio::test]
    async fn test_owner_cannot_be_demoted_or_deleted() {
        let pool = test_pool().await;
        let owner = get_owner_user_id(&pool).await.unwrap();

        assert!(
            !set_user_admin(&pool, owner, false).await,
            "the owner's admin flag must not be revocable"
        );
        assert!(
            !delete_user(&pool, owner).await,
            "the owner must not be deletable"
        );

        // Still there, still an owner, still an admin.
        create_session(&pool, "s", "2099-01-01T00:00:00", owner).await;
        let s = get_session(&pool, "s").await.unwrap();
        assert!(s.is_owner);
        assert!(s.is_effective_admin());
    }

    /// Granting and revoking admin works on a member, and is exactly what
    /// `is_effective_admin` reports.
    #[tokio::test]
    async fn test_grant_and_revoke_admin_on_a_member() {
        let pool = test_pool().await;
        let id = create_user(&pool, "alex", "hash").await.unwrap();
        create_session(&pool, "s", "2099-01-01T00:00:00", id).await;

        assert!(!get_session(&pool, "s").await.unwrap().is_effective_admin());
        assert!(set_user_admin(&pool, id, true).await);
        assert!(get_session(&pool, "s").await.unwrap().is_effective_admin());
        assert!(set_user_admin(&pool, id, false).await);
        assert!(!get_session(&pool, "s").await.unwrap().is_effective_admin());
    }

    /// A created account is a member — never an owner, never an admin.
    #[tokio::test]
    async fn test_created_users_are_plain_members() {
        let pool = test_pool().await;
        let id = create_user(&pool, "alex", "hash").await.unwrap();
        let row = list_users(&pool)
            .await
            .into_iter()
            .find(|u| u.id == id)
            .unwrap();
        assert!(!row.is_owner);
        assert!(!row.is_admin);
        assert!(row.has_pin);

        // Names are unique case-insensitively, so "Alex" cannot shadow "alex".
        assert!(create_user(&pool, "ALEX", "hash").await.is_err());
    }

    /// Deleting a member takes every trace of them with it.
    ///
    /// Nothing cascades — the pool runs with `foreign_keys` off — so each table
    /// is cleared by hand, and a missed one would leave rows keyed to an id
    /// that `AUTOINCREMENT` eventually reissues. The next member created would
    /// open their tracker onto a stranger's food log.
    #[tokio::test]
    async fn test_deleting_a_member_removes_all_their_data() {
        let pool = test_pool().await;
        let alex = UserId(create_user(&pool, "alex", "hash").await.unwrap());
        let food = seed_food(&pool, "Oats", 380.0, 13.0, OWNER).await;

        insert_meal_entry(&pool, food, "2026-08-16", 80.0, "breakfast", alex)
            .await
            .unwrap();
        upsert_weight(&pool, "2026-08-16", 61.0, alex).await;
        set_targets(&pool, 1800.0, 120.0, 180.0, 60.0, alex).await;
        toggle_food_favourite(&pool, food, alex).await;
        create_recipe_from_slot(&pool, "Alex's breakfast", "2026-08-16", "breakfast", alex)
            .await
            .unwrap();
        create_session(&pool, "alex-session", "2099-01-01T00:00:00", alex.get()).await;
        save_credential(&pool, "alex-cred", "{}", alex.get()).await;

        assert!(delete_user(&pool, alex.get()).await);

        for (table, n) in [
            ("meal_entries", 0),
            ("weights", 0),
            ("targets", 0),
            ("user_food_prefs", 0),
            ("recipes", 0),
            ("recipe_items", 0),
            ("sessions", 0),
            ("passkey_credentials", 0),
        ] {
            let count: i64 =
                sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE user_id = ?"))
                    .bind(alex.get())
                    .fetch_one(&pool)
                    .await
                    .unwrap_or(0);
            // recipe_items has no user_id; checked separately below.
            if table != "recipe_items" {
                assert_eq!(count, n, "{table} still holds rows for the deleted user");
            }
        }
        let orphan_items: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM recipe_items")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(orphan_items, 0, "recipe_items orphaned by the delete");

        // The session is gone, so the cookie no longer authenticates.
        assert!(get_session(&pool, "alex-session").await.is_none());

        // And the shared catalog is untouched — deleting a person must not
        // delete the food everybody uses.
        assert_eq!(get_food_items(&pool, OWNER).await.len(), 1);
    }

    /// Wrong PINs lock the account, and the lock is absolute-timestamped so a
    /// restart cannot reset an attacker's budget.
    #[tokio::test]
    async fn test_pin_lockout_after_repeated_failures() {
        let pool = test_pool().await;
        let id = create_user(&pool, "alex", "hash").await.unwrap();

        for i in 1..crate::pin::MAX_PIN_ATTEMPTS {
            record_failed_pin(&pool, id).await;
            let u = get_user_by_name(&pool, "alex").await.unwrap();
            assert_eq!(u.failed_pin_attempts, i);
            assert!(!u.is_locked, "locked early, after {i} attempts");
        }

        record_failed_pin(&pool, id).await;
        let u = get_user_by_name(&pool, "alex").await.unwrap();
        assert!(
            u.is_locked,
            "not locked after {} attempts",
            crate::pin::MAX_PIN_ATTEMPTS
        );

        // Setting a PIN clears the lock — this is how the owner rescues someone
        // who locked themselves out.
        assert!(set_user_pin(&pool, id, "newhash").await);
        let u = get_user_by_name(&pool, "alex").await.unwrap();
        assert!(!u.is_locked);
        assert_eq!(u.failed_pin_attempts, 0);
    }

    /// A successful login clears the failure budget.
    #[tokio::test]
    async fn test_successful_login_clears_failed_attempts() {
        let pool = test_pool().await;
        let id = create_user(&pool, "alex", "hash").await.unwrap();
        record_failed_pin(&pool, id).await;
        record_failed_pin(&pool, id).await;
        assert_eq!(
            get_user_by_name(&pool, "alex")
                .await
                .unwrap()
                .failed_pin_attempts,
            2
        );
        clear_failed_pins(&pool, id).await;
        assert_eq!(
            get_user_by_name(&pool, "alex")
                .await
                .unwrap()
                .failed_pin_attempts,
            0
        );
    }

    /// Lookup by name is case-insensitive, matching the UNIQUE COLLATE NOCASE
    /// index — someone who typed "Alex" logs in as "alex".
    #[tokio::test]
    async fn test_user_lookup_is_case_insensitive() {
        let pool = test_pool().await;
        create_user(&pool, "alex", "hash").await.unwrap();
        assert!(get_user_by_name(&pool, "ALEX").await.is_some());
        assert!(get_user_by_name(&pool, "Alex").await.is_some());
        assert!(get_user_by_name(&pool, "alexx").await.is_none());
    }

    /// The seeded owner has no PIN, and their empty hash must never verify —
    /// otherwise an empty PIN would log in as the owner.
    #[tokio::test]
    async fn test_owner_without_pin_cannot_be_reached_by_an_empty_pin() {
        let pool = test_pool().await;
        let owner = get_user_by_name(&pool, "admin").await.expect("owner row");
        assert_eq!(owner.pin_hash, "", "the seeded owner has no PIN");
        assert!(!crate::pin::verify_pin("", &owner.pin_hash));
        assert!(!crate::pin::verify_pin("1234", &owner.pin_hash));
    }

    // ── Multi-user isolation (pack 2) ────────────────────────────────────────

    /// The pack's headline claim: two people logging the same day see only
    /// their own food, weight and targets.
    #[tokio::test]
    async fn test_two_users_do_not_see_each_others_day() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let chicken = seed_food(&pool, "Chicken", 165.0, 31.0, OWNER).await;
        let oats = seed_food(&pool, "Oats", 380.0, 13.0, OWNER).await;

        insert_meal_entry(&pool, chicken, "2026-08-16", 200.0, "lunch", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, oats, "2026-08-16", 80.0, "breakfast", alex)
            .await
            .unwrap();

        let owner_day = get_meal_entries_for_date(&pool, "2026-08-16", OWNER).await;
        let alex_day = get_meal_entries_for_date(&pool, "2026-08-16", alex).await;
        assert_eq!(owner_day.len(), 1);
        assert_eq!(alex_day.len(), 1);
        assert_eq!(owner_day[0].food_name, "Chicken");
        assert_eq!(alex_day[0].food_name, "Oats");

        // Weights: the old schema had `date` as the primary key, so this pair
        // of writes would have been one row before the rebuild.
        upsert_weight(&pool, "2026-08-16", 82.0, OWNER).await;
        upsert_weight(&pool, "2026-08-16", 61.5, alex).await;
        assert_eq!(get_latest_weight(&pool, OWNER).await.unwrap().1, 82.0);
        assert_eq!(get_latest_weight(&pool, alex).await.unwrap().1, 61.5);

        // Targets: likewise a single `CHECK (id = 1)` row before.
        set_targets(&pool, 3000.0, 200.0, 300.0, 90.0, OWNER).await;
        set_targets(&pool, 1800.0, 120.0, 180.0, 60.0, alex).await;
        assert_eq!(get_targets(&pool, OWNER).await.calories, 3000.0);
        assert_eq!(get_targets(&pool, alex).await.calories, 1800.0);
    }

    /// A user with no targets row gets the house defaults, not zeroes.
    ///
    /// Migration 018 seeds no row per user, so this is what a brand-new account
    /// reads on its first visit — zeroes would divide the progress rings by
    /// nothing and render the day as infinitely over target.
    #[tokio::test]
    async fn test_new_user_gets_default_targets() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let t = get_targets(&pool, alex).await;
        assert_eq!(t.calories, 2400.0);
        assert_eq!(t.protein, 165.0);
    }

    /// **The IDOR test.** Entry ids are sequential, so the ids worth trying are
    /// the ones either side of your own.
    ///
    /// Accepting a `UserId` is not the same as using it: each of these
    /// functions would compile, typecheck and pass every single-user test with
    /// the owner filter missing from its `WHERE` clause. This is the test that
    /// notices.
    #[tokio::test]
    async fn test_entry_addressed_by_id_is_not_reachable_by_another_user() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let chicken = seed_food(&pool, "Chicken", 165.0, 31.0, OWNER).await;

        let victim = insert_meal_entry(&pool, chicken, "2026-08-16", 200.0, "lunch", OWNER)
            .await
            .unwrap();

        // Read: invisible.
        assert!(
            get_meal_entry(&pool, victim, alex).await.is_none(),
            "another user's entry must not be readable by id"
        );
        assert!(get_meal_entry(&pool, victim, OWNER).await.is_some());

        // Update: refused, and genuinely unchanged.
        assert!(
            !update_meal_entry(&pool, victim, 999.0, "dinner", alex).await,
            "another user's entry must not be editable by id"
        );
        let after = get_meal_entry(&pool, victim, OWNER).await.unwrap();
        assert_eq!(after.grams, 200.0, "the victim's entry was modified");
        assert_eq!(after.slot, "lunch");

        // Delete: refused, and still there.
        assert!(
            !delete_meal_entry(&pool, victim, alex).await,
            "another user's entry must not be deletable by id"
        );
        assert!(get_meal_entry(&pool, victim, OWNER).await.is_some());

        // The owner can still do all three — the gate is ownership, not a
        // blanket refusal.
        assert!(update_meal_entry(&pool, victim, 250.0, "dinner", OWNER).await);
        assert!(delete_meal_entry(&pool, victim, OWNER).await);
        assert!(get_meal_entry(&pool, victim, OWNER).await.is_none());
    }

    /// Recipes are private; logging or deleting someone else's does nothing.
    #[tokio::test]
    async fn test_recipes_are_private_to_their_owner() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let chicken = seed_food(&pool, "Chicken", 165.0, 31.0, OWNER).await;
        insert_meal_entry(&pool, chicken, "2026-08-16", 200.0, "lunch", OWNER)
            .await
            .unwrap();

        let rid = create_recipe_from_slot(&pool, "Owner's lunch", "2026-08-16", "lunch", OWNER)
            .await
            .expect("recipe created");

        assert_eq!(get_recipes_with_totals(&pool, OWNER).await.len(), 1);
        assert!(
            get_recipes_with_totals(&pool, alex).await.is_empty(),
            "recipes must not be listed to other users"
        );

        // Logging someone else's recipe inserts nothing.
        assert!(
            log_recipe(&pool, rid, "2026-08-17", "dinner", alex)
                .await
                .is_empty(),
            "another user's recipe must not be loggable"
        );
        assert!(get_meal_entries_for_date(&pool, "2026-08-17", alex)
            .await
            .is_empty());

        // Deleting someone else's does nothing, and leaves it *wholly* intact.
        //
        // The item_count assertion is the load-bearing one and is here on
        // purpose: `delete_recipe` deletes the child rows first, gated on the
        // parent's ownership by an `EXISTS`. Drop that `EXISTS` and the recipe
        // row survives — so `get_recipes_with_totals(..).len() == 1` still
        // passes — while its items are silently gone. Checking only the count
        // would let the subtlest SQL in the pack fail unnoticed.
        assert!(!delete_recipe(&pool, rid, alex).await);
        let survivors = get_recipes_with_totals(&pool, OWNER).await;
        assert_eq!(survivors.len(), 1);
        assert_eq!(
            survivors[0].item_count, 1,
            "another user's delete stripped the recipe's items"
        );
        assert!(survivors[0].total_cal > 0.0);

        // The owner's own calls work.
        assert_eq!(
            log_recipe(&pool, rid, "2026-08-17", "dinner", OWNER)
                .await
                .len(),
            1
        );
        assert!(delete_recipe(&pool, rid, OWNER).await);
    }

    /// The catalog is shared; the opinions about it are not.
    #[tokio::test]
    async fn test_catalog_is_shared_but_preferences_are_not() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let oats = seed_food(&pool, "Oats", 380.0, 13.0, OWNER).await;

        // Shared: a food added by one is visible to the other.
        assert_eq!(get_food_items(&pool, alex).await.len(), 1);
        assert_eq!(search_food_items(&pool, "Oat", alex).await.len(), 1);

        // Not shared: favouriting is personal.
        toggle_food_favourite(&pool, oats, OWNER).await;
        assert_eq!(
            get_food_item(&pool, oats, OWNER)
                .await
                .unwrap()
                .is_favourite,
            1
        );
        assert_eq!(
            get_food_item(&pool, oats, alex).await.unwrap().is_favourite,
            0,
            "one user's favourite must not become everyone's"
        );

        // Alex favourites it too; both are true independently, and un-
        // favouriting one leaves the other alone.
        toggle_food_favourite(&pool, oats, alex).await;
        assert_eq!(
            get_food_item(&pool, oats, alex).await.unwrap().is_favourite,
            1
        );
        toggle_food_favourite(&pool, oats, alex).await;
        assert_eq!(
            get_food_item(&pool, oats, alex).await.unwrap().is_favourite,
            0
        );
        assert_eq!(
            get_food_item(&pool, oats, OWNER)
                .await
                .unwrap()
                .is_favourite,
            1,
            "the owner's favourite survived another user toggling theirs"
        );

        // A food with no preference row at all reads as "no opinion" rather
        // than dropping out of the catalog — the LEFT JOIN, not an INNER one.
        let fresh = seed_food(&pool, "Rice", 130.0, 2.7, OWNER).await;
        let seen = get_food_item(&pool, fresh, alex)
            .await
            .expect("still listed");
        assert_eq!(seen.is_favourite, 0);
        assert_eq!(seen.custom_portions, "");
        assert_eq!(seen.default_portion_g, None);
    }

    /// Editing a food writes shared facts to the catalog and personal ones to
    /// the editor's own preference row.
    #[tokio::test]
    async fn test_food_edit_splits_shared_facts_from_personal_opinions() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let oats = seed_food(&pool, "Oats", 380.0, 13.0, OWNER).await;

        update_food_item(
            &pool,
            oats,
            "Rolled Oats",
            "Quaker",
            None,
            370.0,
            13.5,
            60.0,
            7.0,
            10.0,
            1.0,
            5.0,
            2.0,
            None,
            "",
            "40,80",
            "",
            "grains",
            true,
            Some(80.0),
            OWNER,
        )
        .await;

        // Shared: Alex sees the corrected nutrition facts and the new name.
        let as_alex = get_food_item(&pool, oats, alex).await.unwrap();
        assert_eq!(as_alex.name, "Rolled Oats");
        assert_eq!(as_alex.calories, 370.0);
        assert_eq!(as_alex.category, "grains");

        // Personal: the favourite flag and portions stayed with the owner.
        assert_eq!(as_alex.is_favourite, 0);
        assert_eq!(as_alex.custom_portions, "");
        assert_eq!(as_alex.default_portion_g, None);

        let as_owner = get_food_item(&pool, oats, OWNER).await.unwrap();
        assert_eq!(as_owner.is_favourite, 1);
        assert_eq!(as_owner.custom_portions, "40,80");
        assert_eq!(as_owner.default_portion_g, Some(80.0));
    }

    /// The aggregates — the ones with no entry id in sight, which read as
    /// perfectly sensible queries while silently totalling the household.
    #[tokio::test]
    async fn test_aggregates_and_copy_day_are_scoped() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let chicken = seed_food(&pool, "Chicken", 165.0, 31.0, OWNER).await;
        let oats = seed_food(&pool, "Oats", 380.0, 13.0, OWNER).await;

        insert_meal_entry(&pool, chicken, "2026-08-16", 100.0, "lunch", OWNER)
            .await
            .unwrap();
        for d in ["2026-08-14", "2026-08-15", "2026-08-16"] {
            insert_meal_entry(&pool, oats, d, 100.0, "breakfast", alex)
                .await
                .unwrap();
        }

        // Calories and protein by range: each sees only their own totals.
        let owner_cal = get_calories_by_date_range(&pool, "2026-08-10", "2026-08-20", OWNER).await;
        assert_eq!(owner_cal.len(), 1);
        assert_eq!(owner_cal[0].1, 165.0);
        let alex_cal = get_calories_by_date_range(&pool, "2026-08-10", "2026-08-20", alex).await;
        assert_eq!(alex_cal.len(), 3);
        assert_eq!(alex_cal[0].1, 380.0);

        let owner_protein =
            get_protein_by_date_range(&pool, "2026-08-10", "2026-08-20", OWNER).await;
        assert_eq!(owner_protein.len(), 1);
        assert_eq!(owner_protein[0].1, 31.0);

        // Logged dates drive the streak: the owner logged one day, not three.
        assert_eq!(get_logged_dates_desc(&pool, 10, OWNER).await.len(), 1);
        assert_eq!(get_logged_dates_desc(&pool, 10, alex).await.len(), 3);

        // Most-logged and recents.
        let top = get_most_logged_between(&pool, "2026-08-10", "2026-08-20", 5, OWNER).await;
        assert_eq!(top, vec![("Chicken".to_string(), 1)]);
        let alex_recent = get_recent_foods(&pool, 10, alex).await;
        assert_eq!(alex_recent.len(), 1);
        assert_eq!(alex_recent[0].name, "Oats");

        // Per-food history is personal even though the food is shared.
        let hist = get_item_log_history(&pool, oats, "2026-08-10", "2026-08-20", OWNER).await;
        assert!(
            hist.is_empty(),
            "the owner never ate Oats — Alex's grams must not appear in their history"
        );

        // Copy-day copies only the copier's own rows.
        let copied = copy_day_entries(&pool, "2026-08-16", "2026-08-20", OWNER).await;
        assert_eq!(copied, 1, "copy-day must not sweep up other users' entries");
        let dest = get_meal_entries_for_date(&pool, "2026-08-20", OWNER).await;
        assert_eq!(dest.len(), 1);
        assert_eq!(dest[0].food_name, "Chicken");
        assert!(get_meal_entries_for_date(&pool, "2026-08-20", alex)
            .await
            .is_empty());
    }

    /// `run_migrations` runs on every boot, and 015 is one of the few that
    /// `.expect()`s rather than shrugging its error off. Every other test calls
    /// it once, so nothing else exercises the second-boot path — and if
    /// `INSERT OR IGNORE` or the partial index ever misbehaved on re-run, the
    /// symptom would be the site failing to start after a deploy restart.
    #[tokio::test]
    async fn test_migrations_are_idempotent_across_boots() {
        let pool = test_pool().await; // first boot
        run_migrations(&pool).await; // second
        run_migrations(&pool).await; // third, for good measure

        let owners: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_owner = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            owners, 1,
            "re-running migrations must not duplicate the owner"
        );

        // And the identity columns still work — not clobbered by a re-ALTER.
        create_session(&pool, "post-reboot", "2099-01-01T00:00:00", 1).await;
        assert!(get_session(&pool, "post-reboot").await.is_some());
    }

    /// Migration 027's backfill runs on every boot too. A plan from before
    /// the migration (no revision at all) gets its current state as its first
    /// one, exactly once; a plan that already has a history gains nothing.
    #[tokio::test]
    async fn test_the_revision_backfill_is_idempotent_across_boots() {
        let pool = test_pool().await; // first boot
        let p = bp_project(&pool, "site", OWNER).await;
        let old = bp_plan(&pool, p, "from-before", OWNER).await;
        let busy = bp_plan(&pool, p, "has-history", OWNER).await;
        // `old` as a database from before 027 holds it: at rev 3, no revisions.
        for rev in 1..3 {
            let saved = save_blueprint_plan(&pool, p, old, OWNER, ONE_MACHINE, rev, &AI).await;
            assert_eq!(saved, BlueprintSaveOutcome::Saved(rev + 1));
            let saved = save_blueprint_plan(&pool, p, busy, OWNER, ONE_MACHINE, rev, &AI).await;
            assert_eq!(saved, BlueprintSaveOutcome::Saved(rev + 1));
        }
        sqlx::query("DELETE FROM blueprint_revisions WHERE plan_id = ?")
            .bind(old)
            .execute(&pool)
            .await
            .unwrap();
        assert!(bp_revisions(&pool, old).await.is_empty());
        let before = bp_revisions(&pool, busy).await;
        assert_eq!(before.len(), 3, "the positive control: three revisions");

        run_migrations(&pool).await; // second boot: the backfill
        let filled = bp_revisions(&pool, old).await;
        assert_eq!(
            filled,
            [(3, "browser".to_string(), ONE_MACHINE.to_string())],
            "the plan's current state, as one revision at its rev"
        );
        // Plain SQL cannot count a document; the history counts it on read.
        let listed = list_blueprint_revisions(&pool, p, old, OWNER).await;
        assert_eq!(listed[0].summary.nodes, 1);

        run_migrations(&pool).await; // third boot: nothing more
        assert_eq!(bp_revisions(&pool, old).await, filled);
        assert_eq!(bp_revisions(&pool, busy).await, before);
    }

    /// A plan that has revisions, but none at its current rev (saved by a
    /// binary from before 027, after a rollback), gets its current state as
    /// a revision at that rev, so the history has a "before" for the next
    /// write; and still only once.
    #[tokio::test]
    async fn test_the_backfill_fills_a_plan_saved_without_a_revision() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        assert_eq!(bp_revisions(&pool, id).await.len(), 1, "rev 1, at creation");
        // Two saves the way the S1–S3 binary made them: the plan only.
        for _ in 0..2 {
            sqlx::query("UPDATE blueprint_plans SET payload = ?, rev = rev + 1 WHERE id = ?")
                .bind(ONE_MACHINE)
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
        run_migrations(&pool).await;
        let revs = bp_revisions(&pool, id).await;
        assert_eq!(revs.len(), 2, "{revs:?}");
        assert!(
            revs.contains(&(3, "browser".to_string(), ONE_MACHINE.to_string())),
            "{revs:?}"
        );
        run_migrations(&pool).await;
        assert_eq!(bp_revisions(&pool, id).await, revs);
    }

    /// Migration 015 seeds exactly one owner, and the partial unique index is
    /// what stops a second one existing. Without this the "owner cannot be
    /// demoted" rule would rest on nothing but the management page's UI.
    #[tokio::test]
    async fn test_single_owner_invariant() {
        let pool = test_pool().await;

        let owner_id = get_owner_user_id(&pool)
            .await
            .expect("owner must be seeded");
        assert_eq!(owner_id, 1);

        let second_owner = sqlx::query("INSERT INTO users (name, is_owner) VALUES ('impostor', 1)")
            .execute(&pool)
            .await;
        assert!(second_owner.is_err(), "a second owner must be rejected");

        // Non-owners are unconstrained — the index is on `is_owner = 1` only.
        for name in ["member-a", "member-b"] {
            sqlx::query("INSERT INTO users (name, is_owner) VALUES (?, 0)")
                .bind(name)
                .execute(&pool)
                .await
                .expect("non-owner insert must succeed");
        }
    }

    /// The session carries its user's flags because `get_session` joins
    /// `users`. A member's session must not report admin.
    #[tokio::test]
    async fn test_session_carries_user_flags() {
        let pool = test_pool().await;

        create_session(&pool, "owner-sess", "2099-01-01T00:00:00", 1).await;
        let owner = get_session(&pool, "owner-sess")
            .await
            .expect("owner session");
        assert!(owner.is_owner);
        assert!(owner.is_effective_admin());

        let member_id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO users (name, is_owner, is_admin) VALUES ('member', 0, 0) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        create_session(&pool, "member-sess", "2099-01-01T00:00:00", member_id).await;
        let member = get_session(&pool, "member-sess")
            .await
            .expect("member session");
        assert!(!member.is_owner);
        assert!(
            !member.is_effective_admin(),
            "a plain member must never read as admin"
        );

        // A granted admin is an effective admin without being the owner.
        sqlx::query("UPDATE users SET is_admin = 1 WHERE id = ?")
            .bind(member_id)
            .execute(&pool)
            .await
            .unwrap();
        let granted = get_session(&pool, "member-sess")
            .await
            .expect("granted session");
        assert!(!granted.is_owner);
        assert!(granted.is_effective_admin());
    }

    /// An orphaned session — user deleted out from under it — must read as
    /// logged out rather than as a session with no permissions. The INNER JOIN
    /// in `get_session` is what makes that the default.
    #[tokio::test]
    async fn test_orphaned_session_reads_as_logged_out() {
        let pool = test_pool().await;
        let member_id = sqlx::query_scalar::<_, i64>(
            "INSERT INTO users (name, is_owner) VALUES ('doomed', 0) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        create_session(&pool, "orphan", "2099-01-01T00:00:00", member_id).await;
        assert!(get_session(&pool, "orphan").await.is_some());

        sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(member_id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(get_session(&pool, "orphan").await.is_none());
    }

    /// A passkey resolves to the user that registered it — the fact that turns
    /// "somebody valid authenticated" into "this person is logged in".
    #[tokio::test]
    async fn test_credential_resolves_to_its_user() {
        let pool = test_pool().await;
        save_credential(&pool, "cred-owner", "{}", 1).await;
        assert_eq!(get_credential_user_id(&pool, "cred-owner").await, Some(1));
        assert_eq!(get_credential_user_id(&pool, "no-such-cred").await, None);
    }

    #[tokio::test]
    async fn test_cleanup_removes_expired() {
        let pool = test_pool().await;
        create_session(&pool, "old-session", "2000-01-01T00:00:00", 1).await;
        save_challenge(&pool, "old-challenge", "{}", "2000-01-01T00:00:00").await;
        cleanup_expired(&pool).await;
        assert!(get_session(&pool, "old-session").await.is_none());
        assert!(take_challenge(&pool, "old-challenge").await.is_none());
    }

    #[tokio::test]
    async fn test_delete_nonexistent_post_returns_none() {
        let pool = test_pool().await;
        let result = delete_post_and_get_urls(&pool, 99999).await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_insert_post_stores_format_and_filesize() {
        let pool = test_pool().await;
        let fmt = crate::models::PostFormat::Single.as_str();
        let post = insert_post(
            &pool,
            "hello",
            "https://example.com/img.jpg",
            "",
            "",
            fmt,
            12345,
            0,
            0,
            crate::models::Visibility::Public,
        )
        .await;
        assert_eq!(post.format, "single");
        assert_eq!(post.file_size_bytes, 12345);
    }

    #[tokio::test]
    async fn test_insert_post_empty_caption() {
        let pool = test_pool().await;
        let fmt = crate::models::PostFormat::Single.as_str();
        let post = insert_post(
            &pool,
            "",
            "https://example.com/img.jpg",
            "",
            "",
            fmt,
            0,
            0,
            0,
            crate::models::Visibility::Public,
        )
        .await;
        assert_eq!(post.caption, "");
    }

    #[tokio::test]
    async fn test_migrations_are_idempotent() {
        let pool = test_pool().await;
        // test_pool() has already run them once; a second pass must not panic.
        // SQLite has no ADD COLUMN IF NOT EXISTS, so every re-run returns a
        // duplicate-column error that the `let _ =` in run_migrations discards.
        run_migrations(&pool).await;
        assert!(
            get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn test_insert_post_persists_dimensions() {
        let pool = test_pool().await;
        let post = insert_post(
            &pool,
            "dimensioned",
            "https://example.com/img.jpg",
            "",
            "",
            crate::models::PostFormat::Single.as_str(),
            0,
            1600,
            900,
            crate::models::Visibility::Public,
        )
        .await;
        assert_eq!(post.image_width, 1600);
        assert_eq!(post.image_height, 900);

        let fetched = &get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin).await[0];
        assert_eq!(
            fetched.image_width, 1600,
            "dimensions survive the insert/select round trip"
        );
        assert_eq!(fetched.image_height, 900);
    }

    #[tokio::test]
    async fn test_legacy_rows_read_back_as_zero_dimensions() {
        let pool = test_pool().await;
        // A pre-012 row: inserted without touching the new columns, exactly as
        // the old insert_post would have. NOT NULL DEFAULT 0 on an ALTER over an
        // existing table is worth pinning down — a NULL here would make Post's
        // i64 fail to decode at runtime rather than at compile time.
        sqlx::query(
            "INSERT INTO posts (caption, image_url, webp_url, avif_url, format, file_size_bytes) \
             VALUES ('old', 'https://example.com/old.jpg', '', '', 'single', 0)",
        )
        .execute(&pool)
        .await
        .expect("legacy-shaped insert succeeds");

        let post = &get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin).await[0];
        assert_eq!(post.image_width, 0, "legacy rows read back as 0, not NULL");
        assert_eq!(post.image_height, 0);
    }

    /// Inserts a post carrying only a caption — the field caption search reads.
    async fn seed_caption(pool: &DbPool, caption: &str) {
        insert_post(
            pool,
            caption,
            "https://example.com/img.jpg",
            "",
            "",
            crate::models::PostFormat::Single.as_str(),
            0,
            0,
            0,
            crate::models::Visibility::Public,
        )
        .await;
    }

    /// A `PostFilter` with only `q` set — the shape every caption-search test
    /// below used before the filter grew a `q`-only path through `PostFilter`.
    fn q_filter(q: &str) -> PostFilter {
        PostFilter {
            q: Some(q.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn test_like_pattern_escapes_wildcards() {
        assert_eq!(like_pattern("100%"), "%100\\%%");
        assert_eq!(like_pattern("a_b"), "%a\\_b%");
        // The escape character itself is doubled first, so it survives as a
        // literal rather than escaping whatever follows it.
        assert_eq!(like_pattern("c:\\x"), "%c:\\\\x%");
        assert_eq!(like_pattern("loomis"), "%loomis%");
    }

    #[test]
    fn test_normalize_tags_trims_and_lowercases() {
        assert_eq!(
            normalize_tags(" Ink , PERSPECTIVE "),
            vec!["ink".to_string(), "perspective".to_string()]
        );
    }

    #[test]
    fn test_normalize_tags_drops_empties_and_dupes() {
        assert_eq!(
            normalize_tags("ink,,Ink, ink ,wash"),
            vec!["ink".to_string(), "wash".to_string()]
        );
    }

    #[test]
    fn test_normalize_tags_drops_over_40_chars() {
        let long_tag = "a".repeat(41);
        let raw = format!("{long_tag},ok");
        assert_eq!(normalize_tags(&raw), vec!["ok".to_string()]);
    }

    #[test]
    fn test_normalize_tags_caps_at_20() {
        let raw = (1..=25)
            .map(|i| format!("t{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let result = normalize_tags(&raw);
        assert_eq!(result.len(), 20);
        let expected: Vec<String> = (1..=20).map(|i| format!("t{i}")).collect();
        assert_eq!(result, expected);
    }

    #[test]
    fn test_normalize_tags_empty_input() {
        assert_eq!(normalize_tags(""), Vec::<String>::new());
    }

    #[test]
    fn test_slugify_basic() {
        assert_eq!(slugify("Figure Studies"), "figure-studies");
    }

    #[test]
    fn test_slugify_collapses_runs_and_trims() {
        assert_eq!(slugify("  Ink & Wash!  "), "ink-wash");
    }

    #[test]
    fn test_slugify_leading_trailing() {
        assert_eq!(slugify("--Inks--"), "inks");
    }

    #[test]
    fn test_slugify_all_junk_is_empty() {
        assert_eq!(slugify("!!!"), "");
    }

    #[tokio::test]
    async fn test_migration_014_is_idempotent() {
        let pool = test_pool().await;
        // test_pool() has already run migrations (including 014) once.
        run_migrations(&pool).await;
        sqlx::query("INSERT INTO tags (name) VALUES ('x')")
            .execute(&pool)
            .await
            .expect("insert into tags should succeed after idempotent re-run");
    }

    #[tokio::test]
    async fn test_get_posts_page_unfiltered_keeps_the_n_plus_1_probe() {
        let pool = test_pool().await;
        for i in 0..21 {
            seed_caption(&pool, &format!("caption {i}")).await;
        }
        // 21 rows come back on page 0: 20 to render plus the has_more probe,
        // which the caller truncates. Page 1 holds the single leftover.
        assert_eq!(
            get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin)
                .await
                .len(),
            21
        );
        assert_eq!(
            get_posts_page(&pool, &PostFilter::default(), 1, Viewer::Admin)
                .await
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn test_get_posts_page_filters_captions_case_insensitively() {
        let pool = test_pool().await;
        seed_caption(&pool, "Loomis head").await;
        seed_caption(&pool, "figure drawing").await;

        let hits = get_posts_page(&pool, &q_filter("loomis"), 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].caption, "Loomis head");
    }

    #[tokio::test]
    async fn test_search_for_a_literal_percent_does_not_match_every_row() {
        let pool = test_pool().await;
        seed_caption(&pool, "100% cotton paper").await;
        seed_caption(&pool, "graphite study").await;

        // Unescaped, the pattern would be %100%% — two wildcards around a
        // literal, which matches every row in the table.
        let hits = get_posts_page(&pool, &q_filter("100%"), 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 1, "a literal % must not act as a wildcard");
        assert_eq!(hits[0].caption, "100% cotton paper");
    }

    #[tokio::test]
    async fn test_search_for_a_literal_underscore_is_not_a_wildcard() {
        let pool = test_pool().await;
        seed_caption(&pool, "study_01").await;
        seed_caption(&pool, "studyA01").await;

        let hits = get_posts_page(&pool, &q_filter("study_0"), 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 1, "_ must match itself, not any character");
        assert_eq!(hits[0].caption, "study_01");
    }

    #[tokio::test]
    async fn test_count_posts_agrees_with_the_filtered_result() {
        let pool = test_pool().await;
        seed_caption(&pool, "gesture study").await;
        seed_caption(&pool, "hand study").await;
        seed_caption(&pool, "colour thumbnail").await;

        assert_eq!(
            count_posts(&pool, &PostFilter::default(), Viewer::Admin)
                .await
                .total,
            3
        );
        assert_eq!(
            count_posts(&pool, &q_filter("study"), Viewer::Admin)
                .await
                .total,
            2
        );
        assert_eq!(
            count_posts(&pool, &q_filter("nothing here"), Viewer::Admin)
                .await
                .total,
            0
        );
        assert_eq!(
            count_posts(&pool, &q_filter("study"), Viewer::Admin)
                .await
                .total as usize,
            get_posts_page(&pool, &q_filter("study"), 0, Viewer::Admin)
                .await
                .len(),
            "the head count and the rendered page must not disagree"
        );
    }

    #[tokio::test]
    async fn test_insert_and_get_food_item() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool,
            "Chicken Breast",
            "Generic",
            None,
            165.0,
            31.0,
            0.0,
            3.6,
            0.0,
            0.0,
            74.0,
            1.0,
            None,
            "",
            "",
            "",
            OWNER,
        )
        .await;
        assert_eq!(item.name, "Chicken Breast");
        assert_eq!(item.calories, 165.0);
        assert!(item.barcode.is_none());
        let items = get_food_items(&pool, OWNER).await;
        assert_eq!(items.len(), 1);
    }

    /// `base_name` shipped as a readable column a whole pack before any form
    /// wrote it, so the write path is the part worth pinning. It also sits
    /// between two other `&str` parameters, where a transposed argument is a
    /// silent bug rather than a compile error — hence the neighbour asserts.
    #[tokio::test]
    async fn test_base_name_survives_insert_and_update() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool,
            "Tinned tuna",
            "Generic",
            None,
            120.0,
            26.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            Some(400.0),
            "tin",
            "125,250",
            "https://example.com/tuna.jpg",
            OWNER,
        )
        .await;
        assert_eq!(item.base_name, "tin");
        assert_eq!(item.custom_portions, "125,250");
        assert_eq!(item.image_url, "https://example.com/tuna.jpg");

        update_food_item(
            &pool,
            item.id,
            "Tinned tuna",
            "Generic",
            None,
            120.0,
            26.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            Some(400.0),
            "can",
            "125,250",
            "https://example.com/tuna.jpg",
            "",
            false,
            None,
            OWNER,
        )
        .await;
        let again = get_food_item(&pool, item.id, OWNER).await.unwrap();
        assert_eq!(again.base_name, "can");
        assert_eq!(again.image_url, "https://example.com/tuna.jpg");
    }

    #[tokio::test]
    async fn test_search_food_items() {
        let pool = test_pool().await;
        insert_food_item(
            &pool,
            "Chicken Breast",
            "Generic",
            None,
            165.0,
            31.0,
            0.0,
            3.6,
            0.0,
            0.0,
            74.0,
            1.0,
            None,
            "",
            "",
            "",
            OWNER,
        )
        .await;
        insert_food_item(
            &pool,
            "Brown Rice",
            "Generic",
            None,
            112.0,
            2.6,
            23.5,
            0.9,
            1.8,
            0.0,
            5.0,
            0.2,
            None,
            "",
            "",
            "",
            OWNER,
        )
        .await;
        let results = search_food_items(&pool, "chicken", OWNER).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Chicken Breast");
    }

    #[tokio::test]
    async fn test_delete_food_item() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool,
            "Test Item",
            "",
            None,
            100.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            None,
            "",
            "",
            "https://example.com/img.jpg",
            OWNER,
        )
        .await;
        let url = delete_food_item(&pool, item.id).await;
        assert_eq!(url, Some("https://example.com/img.jpg".to_string()));
        assert!(get_food_items(&pool, OWNER).await.is_empty());
    }

    #[tokio::test]
    async fn test_insert_meal_entry_and_get_for_date() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool,
            "White Rice",
            "",
            None,
            130.0,
            2.7,
            28.6,
            0.3,
            0.4,
            0.0,
            1.0,
            0.1,
            None,
            "",
            "",
            "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, item.id, "2026-04-09", 200.0, "other", OWNER)
            .await
            .unwrap();
        let entries = get_meal_entries_for_date(&pool, "2026-04-09", OWNER).await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].food_name, "White Rice");
        assert_eq!(entries[0].grams, 200.0);
        assert!((entries[0].calories - 260.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_delete_meal_entry() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool, "Apple", "", None, 52.0, 0.3, 14.0, 0.2, 2.4, 10.0, 1.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        let entry_id = insert_meal_entry(&pool, item.id, "2026-04-09", 150.0, "other", OWNER)
            .await
            .unwrap();
        delete_meal_entry(&pool, entry_id, OWNER).await;
        assert!(get_meal_entries_for_date(&pool, "2026-04-09", OWNER)
            .await
            .is_empty());
    }

    fn no_filters() -> TaskFilters {
        TaskFilters {
            subject: String::new(),
            difficulty: String::new(),
            task_type: String::new(),
            sort: "newest".to_string(),
        }
    }

    async fn seed_image(pool: &DbPool) -> i64 {
        insert_task_image(pool, "Test model", "https://example.com/model.jpg").await;
        get_task_images(pool).await[0].id
    }

    #[tokio::test]
    async fn test_insert_task_and_get() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(
            &pool,
            img_id,
            "Draw the hands",
            "Focus on the hands only",
            "anatomy",
            "hard",
            "focus study",
        )
        .await;
        let tasks = get_tasks_filtered(&pool, &no_filters()).await;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "Draw the hands");
        assert_eq!(tasks[0].image_url, "https://example.com/model.jpg");
        assert_eq!(tasks[0].image_title, "Test model");
        assert!(!tasks[0].completed);
    }

    #[tokio::test]
    async fn test_multiple_tasks_on_one_image() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(
            &pool,
            img_id,
            "Focus on hands",
            "",
            "anatomy",
            "hard",
            "focus study",
        )
        .await;
        insert_drawing_task(
            &pool,
            img_id,
            "Redraw in ink style",
            "",
            "style",
            "medium",
            "style study",
        )
        .await;
        insert_drawing_task(
            &pool,
            img_id,
            "Change the lighting",
            "",
            "lighting",
            "easy",
            "modification",
        )
        .await;
        let tasks = get_tasks_filtered(&pool, &no_filters()).await;
        assert_eq!(tasks.len(), 3);
        assert!(tasks.iter().all(|t| t.image_id == img_id));
    }

    #[tokio::test]
    async fn test_task_filters() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(&pool, img_id, "A", "", "anatomy", "hard", "focus study").await;
        insert_drawing_task(&pool, img_id, "B", "", "style", "easy", "style study").await;

        let mut f = no_filters();
        f.subject = "anatomy".to_string();
        let tasks = get_tasks_filtered(&pool, &f).await;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "A");

        let mut f = no_filters();
        f.difficulty = "easy".to_string();
        let tasks = get_tasks_filtered(&pool, &f).await;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "B");

        let mut f = no_filters();
        f.task_type = "style study".to_string();
        let tasks = get_tasks_filtered(&pool, &f).await;
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "B");
    }

    #[tokio::test]
    async fn test_task_sort_by_difficulty() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(&pool, img_id, "hard one", "", "", "hard", "").await;
        insert_drawing_task(&pool, img_id, "easy one", "", "", "easy", "").await;
        insert_drawing_task(&pool, img_id, "medium one", "", "", "medium", "").await;

        let mut f = no_filters();
        f.sort = "easiest".to_string();
        let tasks = get_tasks_filtered(&pool, &f).await;
        let difficulties: Vec<&str> = tasks.iter().map(|t| t.difficulty.as_str()).collect();
        assert_eq!(difficulties, vec!["easy", "medium", "hard"]);

        f.sort = "hardest".to_string();
        let tasks = get_tasks_filtered(&pool, &f).await;
        let difficulties: Vec<&str> = tasks.iter().map(|t| t.difficulty.as_str()).collect();
        assert_eq!(difficulties, vec!["hard", "medium", "easy"]);
    }

    #[tokio::test]
    async fn test_set_task_completed_is_idempotent() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(&pool, img_id, "finish me", "", "", "medium", "").await;
        let id = get_tasks_filtered(&pool, &no_filters()).await[0].id;

        set_task_completed(&pool, id, true).await;
        assert!(get_tasks_filtered(&pool, &no_filters()).await[0].completed);
        // A second "done" from a stale card must not undo it.
        set_task_completed(&pool, id, true).await;
        assert!(get_tasks_filtered(&pool, &no_filters()).await[0].completed);
        set_task_completed(&pool, id, false).await;
        assert!(!get_tasks_filtered(&pool, &no_filters()).await[0].completed);
    }

    #[tokio::test]
    async fn test_insert_task_with_missing_image_fails_cleanly() {
        let pool = test_pool().await;
        // No task_images row with id 999 — the FK (enforced: sqlx enables
        // PRAGMA foreign_keys by default) must reject this without panicking.
        assert!(!insert_drawing_task(&pool, 999, "orphan", "", "", "medium", "").await);
        assert!(get_tasks_filtered(&pool, &no_filters()).await.is_empty());
    }

    #[tokio::test]
    async fn test_delete_task_image_removes_tasks() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(&pool, img_id, "orphan-to-be", "", "", "medium", "").await;

        let url = delete_task_image(&pool, img_id).await;
        assert_eq!(url, Some("https://example.com/model.jpg".to_string()));
        assert!(get_task_images(&pool).await.is_empty());
        assert!(get_tasks_filtered(&pool, &no_filters()).await.is_empty());
    }

    #[tokio::test]
    async fn test_delete_drawing_task() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(&pool, img_id, "delete me", "", "", "medium", "").await;
        let id = get_tasks_filtered(&pool, &no_filters()).await[0].id;
        delete_drawing_task(&pool, id).await;
        assert!(get_tasks_filtered(&pool, &no_filters()).await.is_empty());
        // image stays
        assert_eq!(get_task_images(&pool).await.len(), 1);
    }

    #[tokio::test]
    async fn test_task_filter_options() {
        let pool = test_pool().await;
        let img_id = seed_image(&pool).await;
        insert_drawing_task(&pool, img_id, "A", "", "anatomy", "hard", "focus study").await;
        insert_drawing_task(&pool, img_id, "B", "", "style", "easy", "style study").await;
        insert_drawing_task(&pool, img_id, "C", "", "", "easy", "").await;

        assert_eq!(get_task_subjects(&pool).await, vec!["anatomy", "style"]);
        assert_eq!(
            get_task_types(&pool).await,
            vec!["focus study", "style study"]
        );
    }

    #[tokio::test]
    async fn test_targets_default_and_set() {
        let pool = test_pool().await;
        let t = get_targets(&pool, OWNER).await;
        assert_eq!(t.calories, 2400.0);
        assert_eq!(t.protein, 165.0);
        set_targets(&pool, 2200.0, 170.0, 240.0, 70.0, OWNER).await;
        let t = get_targets(&pool, OWNER).await;
        assert_eq!(t.calories, 2200.0);
        assert_eq!(t.fat, 70.0);
    }

    #[tokio::test]
    async fn test_favourite_and_category_roundtrip() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool,
            "Skyr",
            "Arla",
            None,
            63.0,
            11.0,
            4.0,
            0.2,
            0.0,
            4.0,
            45.0,
            0.1,
            Some(450.0),
            "",
            "",
            "",
            OWNER,
        )
        .await;
        assert_eq!(item.category, "");
        assert_eq!(item.is_favourite, 0);
        toggle_food_favourite(&pool, item.id, OWNER).await;
        assert_eq!(
            get_food_item(&pool, item.id, OWNER)
                .await
                .unwrap()
                .is_favourite,
            1
        );
        update_food_item(
            &pool,
            item.id,
            "Skyr",
            "Arla",
            None,
            63.0,
            11.0,
            4.0,
            0.2,
            0.0,
            4.0,
            45.0,
            0.1,
            Some(450.0),
            "",
            "",
            "",
            "Dairy & eggs",
            true,
            Some(170.0),
            OWNER,
        )
        .await;
        let item = get_food_item(&pool, item.id, OWNER).await.unwrap();
        assert_eq!(item.category, "Dairy & eggs");
        assert_eq!(item.is_favourite, 1);
        assert_eq!(item.default_portion_g, Some(170.0));
        toggle_food_favourite(&pool, item.id, OWNER).await;
        assert_eq!(
            get_food_item(&pool, item.id, OWNER)
                .await
                .unwrap()
                .is_favourite,
            0
        );
    }

    #[tokio::test]
    async fn test_item_log_history() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool, "Oats", "", None, 379.0, 13.0, 60.0, 6.5, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, item.id, "2026-07-30", 80.0, "breakfast", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, item.id, "2026-07-30", 40.0, "snack", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, item.id, "2026-07-31", 80.0, "breakfast", OWNER)
            .await
            .unwrap();
        let hist = get_item_log_history(&pool, item.id, "2026-07-18", "2026-07-31", OWNER).await;
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0], ("2026-07-30".to_string(), 120.0));
    }

    #[tokio::test]
    async fn test_recent_foods_dedup_and_order() {
        let pool = test_pool().await;
        let a = insert_food_item(
            &pool, "Skyr", "", None, 63.0, 11.0, 4.0, 0.2, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        let b = insert_food_item(
            &pool, "Oats", "", None, 379.0, 13.2, 60.1, 6.5, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, a.id, "2026-07-30", 250.0, "breakfast", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, b.id, "2026-07-31", 80.0, "breakfast", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, a.id, "2026-08-01", 300.0, "snack", OWNER)
            .await
            .unwrap();
        let recent = get_recent_foods(&pool, 8, OWNER).await;
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].name, "Skyr"); // most recently logged first
        assert_eq!(recent[0].last_grams, 300.0); // grams of the latest log
        assert_eq!(recent[0].last_slot, "snack");
    }

    #[tokio::test]
    async fn test_get_food_item_by_barcode() {
        let pool = test_pool().await;
        insert_food_item(
            &pool,
            "Bar",
            "Barebells",
            Some("5060123456789"),
            200.0,
            20.0,
            16.0,
            8.0,
            0.0,
            0.0,
            0.0,
            0.0,
            Some(55.0),
            "",
            "",
            "",
            OWNER,
        )
        .await;
        assert!(get_food_item_by_barcode(&pool, "5060123456789", OWNER)
            .await
            .is_some());
        assert!(get_food_item_by_barcode(&pool, "0000000000000", OWNER)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn test_weight_upsert_and_range() {
        let pool = test_pool().await;
        upsert_weight(&pool, "2026-07-30", 82.7, OWNER).await;
        upsert_weight(&pool, "2026-07-31", 82.4, OWNER).await;
        upsert_weight(&pool, "2026-07-31", 82.5, OWNER).await; // same-day overwrite
        let all = get_weights_since(&pool, "2026-07-01", OWNER).await;
        assert_eq!(all.len(), 2);
        assert_eq!(all[1], ("2026-07-31".to_string(), 82.5));
        assert_eq!(
            get_latest_weight(&pool, OWNER).await,
            Some(("2026-07-31".to_string(), 82.5))
        );
    }

    #[tokio::test]
    async fn test_recipe_create_and_log() {
        let pool = test_pool().await;
        let a = insert_food_item(
            &pool, "Oats", "", None, 379.0, 13.0, 60.0, 6.5, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        let b = insert_food_item(
            &pool, "Skyr", "", None, 63.0, 11.0, 4.0, 0.2, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, a.id, "2026-07-31", 80.0, "breakfast", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, b.id, "2026-07-31", 250.0, "breakfast", OWNER)
            .await
            .unwrap();
        assert!(
            create_recipe_from_slot(&pool, "Overnight oats", "2026-07-31", "dinner", OWNER)
                .await
                .is_none()
        ); // empty slot
        let rid =
            create_recipe_from_slot(&pool, "Overnight oats", "2026-07-31", "breakfast", OWNER)
                .await
                .unwrap();
        let recipes = get_recipes_with_totals(&pool, OWNER).await;
        assert_eq!(recipes.len(), 1);
        assert_eq!(recipes[0].item_count, 2);
        assert!((recipes[0].total_cal - (379.0 * 0.8 + 63.0 * 2.5)).abs() < 0.1);
        let inserted = log_recipe(&pool, rid, "2026-08-01", "snack", OWNER).await;
        assert_eq!(inserted.len(), 2);
        // The ids are what the toast's Undo removes, so they must be the real
        // entry ids and not, say, row ordinals.
        let entry_ids: Vec<i64> = get_meal_entries_for_date(&pool, "2026-08-01", OWNER)
            .await
            .iter()
            .map(|e| e.entry_id)
            .collect();
        assert!(
            inserted.iter().all(|id| entry_ids.contains(id)),
            "log_recipe must return the ids it actually inserted"
        );
        let entries = get_meal_entries_for_date(&pool, "2026-08-01", OWNER).await;
        assert!(entries.iter().all(|e| e.slot == "snack"));
        delete_recipe(&pool, rid, OWNER).await;
        assert!(get_recipes_with_totals(&pool, OWNER).await.is_empty());
    }

    #[tokio::test]
    async fn test_protein_range_and_logged_dates() {
        let pool = test_pool().await;
        let a = insert_food_item(
            &pool, "Chicken", "", None, 165.0, 31.0, 0.0, 3.6, 0.0, 0.0, 0.0, 0.0, None, "", "",
            "", OWNER,
        )
        .await;
        insert_meal_entry(&pool, a.id, "2026-07-30", 200.0, "lunch", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, a.id, "2026-07-31", 100.0, "lunch", OWNER)
            .await
            .unwrap();
        let prot = get_protein_by_date_range(&pool, "2026-07-30", "2026-07-31", OWNER).await;
        assert_eq!(prot.len(), 2);
        assert!((prot[0].1 - 62.0).abs() < 0.01);
        assert_eq!(
            get_logged_dates_desc(&pool, 10, OWNER).await,
            vec!["2026-07-31", "2026-07-30"]
        );
        let most = get_most_logged_between(&pool, "2026-07-27", "2026-08-02", 5, OWNER).await;
        assert_eq!(most[0], ("Chicken".to_string(), 2));
    }

    #[tokio::test]
    async fn test_copy_day_entries() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool, "Oats", "", None, 379.0, 13.2, 60.1, 6.5, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, item.id, "2026-07-31", 80.0, "breakfast", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, item.id, "2026-07-31", 120.0, "lunch", OWNER)
            .await
            .unwrap();
        let copied = copy_day_entries(&pool, "2026-07-31", "2026-08-01", OWNER).await;
        assert_eq!(copied, 2);
        let entries = get_meal_entries_for_date(&pool, "2026-08-01", OWNER).await;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].slot, "breakfast");
        assert_eq!(entries[1].grams, 120.0);
    }

    #[tokio::test]
    async fn test_calories_by_date_range() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool, "Rice", "", None, 100.0, 2.0, 20.0, 1.0, 0.0, 0.0, 0.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, item.id, "2026-07-27", 100.0, "lunch", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, item.id, "2026-07-27", 50.0, "dinner", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, item.id, "2026-07-29", 200.0, "lunch", OWNER)
            .await
            .unwrap();
        insert_meal_entry(&pool, item.id, "2026-08-05", 100.0, "lunch", OWNER)
            .await
            .unwrap(); // outside range
        let rows = get_calories_by_date_range(&pool, "2026-07-26", "2026-08-01", OWNER).await;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "2026-07-27");
        assert!((rows[0].1 - 150.0).abs() < 0.01);
        assert!((rows[1].1 - 200.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_meal_entry_slot_roundtrip() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool, "Skyr", "", None, 63.0, 11.0, 4.0, 0.2, 0.0, 4.0, 45.0, 0.1, None, "", "", "",
            OWNER,
        )
        .await;
        let id = insert_meal_entry(&pool, item.id, "2026-08-01", 250.0, "breakfast", OWNER)
            .await
            .unwrap();
        let entries = get_meal_entries_for_date(&pool, "2026-08-01", OWNER).await;
        assert_eq!(entries[0].slot, "breakfast");
        assert_eq!(entries[0].food_item_id, item.id);
        update_meal_entry(&pool, id, 300.0, "lunch", OWNER).await;
        let entries = get_meal_entries_for_date(&pool, "2026-08-01", OWNER).await;
        assert_eq!(entries[0].grams, 300.0);
        assert_eq!(entries[0].slot, "lunch");
        let raw = get_meal_entry(&pool, id, OWNER).await.unwrap();
        assert_eq!(raw.slot, "lunch");
    }

    #[tokio::test]
    async fn test_meal_entry_wrong_date_not_returned() {
        let pool = test_pool().await;
        let item = insert_food_item(
            &pool, "Banana", "", None, 89.0, 1.1, 23.0, 0.3, 2.6, 12.0, 1.0, 0.0, None, "", "", "",
            OWNER,
        )
        .await;
        insert_meal_entry(&pool, item.id, "2026-04-08", 100.0, "other", OWNER)
            .await
            .unwrap();
        let entries = get_meal_entries_for_date(&pool, "2026-04-09", OWNER).await;
        assert!(entries.is_empty());
    }

    // ===== Visibility model (migration 013) =====

    /// Inserts a post and sets its state.
    ///
    /// Two steps because `insert_post` does not take a visibility yet — the
    /// upload's field arrives with the PATCH route. Every post therefore starts
    /// `public` and is moved, which also exercises `set_post_visibility` on the
    /// way to every other assertion.
    async fn post_with(pool: &DbPool, caption: &str, visibility: Visibility) -> Post {
        let post = insert_post(
            pool,
            caption,
            "https://example.com/img.jpg",
            "",
            "",
            crate::models::PostFormat::Single.as_str(),
            0,
            0,
            0,
            crate::models::Visibility::Public,
        )
        .await;
        set_post_visibility(pool, post.id, visibility).await;
        post
    }

    async fn one_of_each(pool: &DbPool) {
        post_with(pool, "shown", Visibility::Public).await;
        post_with(pool, "linked", Visibility::Unlisted).await;
        post_with(pool, "secret", Visibility::Hidden).await;
    }

    #[tokio::test]
    async fn test_get_posts_page_visitor_sees_only_public() {
        let pool = test_pool().await;
        one_of_each(&pool).await;
        let posts = get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Visitor).await;
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].caption, "shown");
    }

    #[tokio::test]
    async fn test_get_posts_page_admin_sees_all() {
        let pool = test_pool().await;
        one_of_each(&pool).await;
        assert_eq!(
            get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin)
                .await
                .len(),
            3
        );
    }

    #[tokio::test]
    async fn test_get_posts_page_visitor_filter_applies_with_search() {
        let pool = test_pool().await;
        post_with(&pool, "a cat study", Visibility::Public).await;
        post_with(&pool, "a cat secret", Visibility::Hidden).await;
        let hits = get_posts_page(&pool, &q_filter("cat"), 0, Viewer::Visitor).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].caption, "a cat study");
    }

    #[tokio::test]
    async fn test_count_posts_visitor_total_is_public_only() {
        let pool = test_pool().await;
        post_with(&pool, "shown", Visibility::Public).await;
        post_with(&pool, "linked", Visibility::Unlisted).await;
        post_with(&pool, "secret one", Visibility::Hidden).await;
        post_with(&pool, "secret two", Visibility::Hidden).await;
        let counts = count_posts(&pool, &PostFilter::default(), Viewer::Visitor).await;
        assert_eq!(counts.total, 1);
        assert_eq!(counts.public, 1);
    }

    #[tokio::test]
    async fn test_count_posts_admin_total_is_everything() {
        let pool = test_pool().await;
        post_with(&pool, "shown", Visibility::Public).await;
        post_with(&pool, "linked", Visibility::Unlisted).await;
        post_with(&pool, "secret one", Visibility::Hidden).await;
        post_with(&pool, "secret two", Visibility::Hidden).await;
        let counts = count_posts(&pool, &PostFilter::default(), Viewer::Admin).await;
        assert_eq!(counts.total, 4);
        assert_eq!(counts.public, 1);
        assert_eq!(counts.unlisted, 1);
        assert_eq!(counts.hidden, 2);
    }

    /// `GROUP BY` returns no row for a state with zero posts, so the struct has
    /// to accumulate into defaults rather than index the result. A portfolio
    /// with nothing hidden is the normal case, not an edge one.
    #[tokio::test]
    async fn test_count_posts_absent_states_are_zero() {
        let pool = test_pool().await;
        post_with(&pool, "one", Visibility::Public).await;
        post_with(&pool, "two", Visibility::Public).await;
        let counts = count_posts(&pool, &PostFilter::default(), Viewer::Admin).await;
        assert_eq!(counts.public, 2);
        assert_eq!(counts.unlisted, 0);
        assert_eq!(counts.hidden, 0);
        assert_eq!(counts.total, 2);
    }

    #[tokio::test]
    async fn test_get_post_by_id_hidden_is_none_for_visitor() {
        let pool = test_pool().await;
        let post = post_with(&pool, "secret", Visibility::Hidden).await;
        assert!(get_post_by_id(&pool, post.id, Viewer::Visitor)
            .await
            .is_none());
        assert!(get_post_by_id(&pool, post.id, Viewer::Admin)
            .await
            .is_some());
    }

    /// The whole point of the state: out of the feed, still served by its
    /// permalink.
    #[tokio::test]
    async fn test_get_post_by_id_unlisted_is_some_for_visitor() {
        let pool = test_pool().await;
        let post = post_with(&pool, "linked", Visibility::Unlisted).await;
        assert!(get_post_by_id(&pool, post.id, Viewer::Visitor)
            .await
            .is_some());
        assert!(get_post_by_id(&pool, post.id, Viewer::Admin)
            .await
            .is_some());
    }

    #[tokio::test]
    async fn test_get_post_by_id_unknown_id_is_none() {
        let pool = test_pool().await;
        assert!(get_post_by_id(&pool, 9999, Viewer::Admin).await.is_none());
    }

    #[tokio::test]
    async fn test_visibility_from_row_fails_closed() {
        assert_eq!(Visibility::from_row("bogus"), Visibility::Hidden);
        assert_eq!(Visibility::from_row(""), Visibility::Hidden);
        assert_eq!(Visibility::from_row("public"), Visibility::Public);
    }

    #[tokio::test]
    async fn test_visibility_from_str_rejects_unknown() {
        assert!(Visibility::from_str("bogus").is_none());
        assert_eq!(Visibility::from_str("unlisted"), Some(Visibility::Unlisted));
    }

    #[tokio::test]
    async fn test_set_post_visibility_round_trip() {
        let pool = test_pool().await;
        let post = post_with(&pool, "moves", Visibility::Public).await;
        assert!(set_post_visibility(&pool, post.id, Visibility::Hidden).await);
        let stored = get_post_by_id(&pool, post.id, Viewer::Admin).await.unwrap();
        assert_eq!(Visibility::from_row(&stored.visibility), Visibility::Hidden);
    }

    #[tokio::test]
    async fn test_set_post_visibility_unknown_id_is_false() {
        let pool = test_pool().await;
        assert!(!set_post_visibility(&pool, 9999, Visibility::Hidden).await);
    }

    /// Guards `admin.rs`'s dashboard call site. Passing `Viewer::Visitor` there
    /// still compiles and still renders — it just silently stops listing the
    /// posts an admin most needs to see.
    #[tokio::test]
    async fn test_admin_dashboard_query_sees_all_states() {
        let pool = test_pool().await;
        one_of_each(&pool).await;
        assert_eq!(
            get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin)
                .await
                .len(),
            3
        );
    }

    // ===== Collections & tags (migration 014) =====

    #[tokio::test]
    async fn test_create_collection_slugs_the_name() {
        let pool = test_pool().await;
        let collection = create_collection(&pool, "Figure Studies")
            .await
            .expect("valid name creates a collection");
        assert_eq!(collection.slug, "figure-studies");
        assert_eq!(collection.name, "Figure Studies");
    }

    #[tokio::test]
    async fn test_create_collection_duplicate_slug() {
        let pool = test_pool().await;
        create_collection(&pool, "Figure Studies").await.unwrap();
        let result = create_collection(&pool, "figure  studies!").await;
        match result {
            Err(CreateCollectionError::DuplicateSlug(name)) => {
                assert_eq!(name, "Figure Studies");
            }
            other => panic!("expected DuplicateSlug(\"Figure Studies\"), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_create_collection_junk_name() {
        let pool = test_pool().await;
        let result = create_collection(&pool, "!!!").await;
        assert!(matches!(result, Err(CreateCollectionError::InvalidName)));
    }

    #[tokio::test]
    async fn test_delete_collection_unlinks_but_keeps_posts() {
        let pool = test_pool().await;
        let post = post_with(&pool, "keeper", Visibility::Public).await;
        let collection = create_collection(&pool, "Figure Studies").await.unwrap();
        assert!(add_post_to_collection(&pool, post.id, collection.id).await);

        assert!(delete_collection(&pool, collection.id).await);
        assert!(get_post_by_id(&pool, post.id, Viewer::Admin)
            .await
            .is_some());
        assert!(get_post_collection_ids(&pool, post.id).await.is_empty());
    }

    #[tokio::test]
    async fn test_delete_collection_unknown_id() {
        let pool = test_pool().await;
        assert!(!delete_collection(&pool, 9999).await);
    }

    #[tokio::test]
    async fn test_set_post_tags_replaces() {
        let pool = test_pool().await;
        let post = post_with(&pool, "tagged", Visibility::Public).await;
        assert!(set_post_tags(&pool, post.id, &["ink".to_string(), "wash".to_string()]).await);
        assert!(set_post_tags(&pool, post.id, &["wash".to_string(), "pencil".to_string()]).await);
        assert_eq!(
            get_post_tags(&pool, post.id).await,
            vec!["pencil".to_string(), "wash".to_string()]
        );
    }

    #[tokio::test]
    async fn test_set_post_tags_empty_clears() {
        let pool = test_pool().await;
        let post = post_with(&pool, "tagged", Visibility::Public).await;
        assert!(set_post_tags(&pool, post.id, &["ink".to_string()]).await);
        assert!(set_post_tags(&pool, post.id, &[]).await);
        assert!(get_post_tags(&pool, post.id).await.is_empty());
    }

    #[tokio::test]
    async fn test_set_post_tags_unknown_post() {
        let pool = test_pool().await;
        assert!(!set_post_tags(&pool, 9999, &["ink".to_string()]).await);
        let tag_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tags")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(tag_count, 0, "an unknown post must not create a tag row");
    }

    #[tokio::test]
    async fn test_add_post_to_collection_idempotent() {
        let pool = test_pool().await;
        let post = post_with(&pool, "member", Visibility::Public).await;
        let collection = create_collection(&pool, "Figure Studies").await.unwrap();
        assert!(add_post_to_collection(&pool, post.id, collection.id).await);
        assert!(add_post_to_collection(&pool, post.id, collection.id).await);
        assert_eq!(get_post_collection_ids(&pool, post.id).await.len(), 1);
    }

    #[tokio::test]
    async fn test_add_post_to_unknown_collection() {
        let pool = test_pool().await;
        let post = post_with(&pool, "lonely", Visibility::Public).await;
        assert!(!add_post_to_collection(&pool, post.id, 999).await);
        assert!(get_post_collection_ids(&pool, post.id).await.is_empty());
    }

    #[tokio::test]
    async fn test_remove_post_from_collection() {
        let pool = test_pool().await;
        let post = post_with(&pool, "member", Visibility::Public).await;
        let collection = create_collection(&pool, "Figure Studies").await.unwrap();
        assert!(add_post_to_collection(&pool, post.id, collection.id).await);
        assert!(remove_post_from_collection(&pool, post.id, collection.id).await);
        assert!(get_post_collection_ids(&pool, post.id).await.is_empty());
    }

    #[tokio::test]
    async fn test_update_post_caption_round_trip() {
        let pool = test_pool().await;
        let post = post_with(&pool, "old caption", Visibility::Public).await;
        assert!(update_post_caption(&pool, post.id, "new caption").await);
        let fetched = get_post_by_id(&pool, post.id, Viewer::Admin).await.unwrap();
        assert_eq!(fetched.caption, "new caption");
        assert!(!update_post_caption(&pool, 9999, "whatever").await);
    }

    #[tokio::test]
    async fn test_list_collections_counts_are_viewer_aware() {
        let pool = test_pool().await;
        let public_post = post_with(&pool, "shown", Visibility::Public).await;
        let hidden_post = post_with(&pool, "secret", Visibility::Hidden).await;
        let collection = create_collection(&pool, "Figure Studies").await.unwrap();
        assert!(add_post_to_collection(&pool, public_post.id, collection.id).await);
        assert!(add_post_to_collection(&pool, hidden_post.id, collection.id).await);

        let visitor_list = list_collections_with_counts(&pool, Viewer::Visitor).await;
        assert_eq!(visitor_list.len(), 1);
        assert_eq!(visitor_list[0].count, 1);

        let admin_list = list_collections_with_counts(&pool, Viewer::Admin).await;
        assert_eq!(admin_list.len(), 1);
        assert_eq!(admin_list[0].count, 2);
    }

    #[tokio::test]
    async fn test_list_collections_empty_hidden_from_visitors() {
        let pool = test_pool().await;
        create_collection(&pool, "Empty").await.unwrap();

        let visitor_list = list_collections_with_counts(&pool, Viewer::Visitor).await;
        assert!(visitor_list.is_empty());

        let admin_list = list_collections_with_counts(&pool, Viewer::Admin).await;
        assert_eq!(admin_list.len(), 1);
        assert_eq!(admin_list[0].count, 0);
    }

    #[tokio::test]
    async fn test_list_tags_counts_are_viewer_aware() {
        let pool = test_pool().await;
        let public_post = post_with(&pool, "shown", Visibility::Public).await;
        let hidden_post = post_with(&pool, "secret", Visibility::Hidden).await;
        let hidden_only_post = post_with(&pool, "shadow", Visibility::Hidden).await;

        assert!(set_post_tags(&pool, public_post.id, &["ink".to_string()]).await);
        assert!(set_post_tags(&pool, hidden_post.id, &["ink".to_string()]).await);
        assert!(set_post_tags(&pool, hidden_only_post.id, &["charcoal".to_string()]).await);

        let visitor_tags = list_tags_with_counts(&pool, Viewer::Visitor).await;
        let ink = visitor_tags.iter().find(|t| t.name == "ink");
        assert_eq!(ink.map(|t| t.count), Some(1));
        assert!(
            visitor_tags.iter().all(|t| t.name != "charcoal"),
            "a tag on hidden posts only must not appear for a visitor"
        );

        let admin_tags = list_tags_with_counts(&pool, Viewer::Admin).await;
        let ink = admin_tags.iter().find(|t| t.name == "ink").unwrap();
        assert_eq!(ink.count, 2);
        let charcoal = admin_tags.iter().find(|t| t.name == "charcoal").unwrap();
        assert_eq!(charcoal.count, 1);
    }

    #[tokio::test]
    async fn test_delete_post_cleans_join_rows() {
        let pool = test_pool().await;
        let post = post_with(&pool, "doomed", Visibility::Public).await;
        let collection = create_collection(&pool, "Figure Studies").await.unwrap();
        assert!(set_post_tags(&pool, post.id, &["ink".to_string()]).await);
        assert!(add_post_to_collection(&pool, post.id, collection.id).await);

        assert!(delete_post_and_get_urls(&pool, post.id).await.is_some());

        assert!(get_post_tags(&pool, post.id).await.is_empty());
        assert!(get_post_collection_ids(&pool, post.id).await.is_empty());
    }

    // ===== PostFilter: the one-macro filter query (Task 3) ==================

    fn tag_filter(tags: &[&str]) -> PostFilter {
        PostFilter {
            tags: tags.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn test_filter_multi_tag_is_and() {
        let pool = test_pool().await;
        let post_a = post_with(&pool, "post a", Visibility::Public).await;
        let post_b = post_with(&pool, "post b", Visibility::Public).await;
        assert!(set_post_tags(&pool, post_a.id, &["ink".to_string()]).await);
        assert!(
            set_post_tags(
                &pool,
                post_b.id,
                &["ink".to_string(), "perspective".to_string()]
            )
            .await
        );

        let both = get_posts_page(
            &pool,
            &tag_filter(&["ink", "perspective"]),
            0,
            Viewer::Admin,
        )
        .await;
        assert_eq!(both.len(), 1, "AND semantics: only the post with both tags");
        assert_eq!(both[0].id, post_b.id);

        let ink_only = get_posts_page(&pool, &tag_filter(&["ink"]), 0, Viewer::Admin).await;
        assert_eq!(ink_only.len(), 2);
    }

    #[tokio::test]
    async fn test_filter_unknown_collection_is_empty() {
        let pool = test_pool().await;
        post_with(&pool, "one", Visibility::Public).await;
        post_with(&pool, "two", Visibility::Public).await;

        let filter = PostFilter {
            collection: Some("no-such-slug".to_string()),
            ..Default::default()
        };
        let hits = get_posts_page(&pool, &filter, 0, Viewer::Admin).await;
        assert!(
            hits.is_empty(),
            "unknown slug must not error, just match nothing"
        );
    }

    #[tokio::test]
    async fn test_filter_collection_scopes() {
        let pool = test_pool().await;
        let post_a = post_with(&pool, "in the collection", Visibility::Public).await;
        let post_b = post_with(&pool, "not in the collection", Visibility::Public).await;
        let collection = create_collection(&pool, "Studies").await.unwrap();
        assert_eq!(collection.slug, "studies");
        assert!(add_post_to_collection(&pool, post_a.id, collection.id).await);

        let filter = PostFilter {
            collection: Some("studies".to_string()),
            ..Default::default()
        };
        let hits = get_posts_page(&pool, &filter, 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, post_a.id);
        assert!(hits.iter().all(|p| p.id != post_b.id));
    }

    #[tokio::test]
    async fn test_filter_like_escape_with_tags() {
        let pool = test_pool().await;
        let matching = post_with(&pool, "100% ink study", Visibility::Public).await;
        let other = post_with(&pool, "loose gesture", Visibility::Public).await;
        assert!(set_post_tags(&pool, matching.id, &["ink".to_string()]).await);
        assert!(set_post_tags(&pool, other.id, &["ink".to_string()]).await);

        let filter = PostFilter {
            q: Some("100%".to_string()),
            tags: vec!["ink".to_string()],
            ..Default::default()
        };
        let hits = get_posts_page(&pool, &filter, 0, Viewer::Admin).await;
        assert_eq!(
            hits.len(),
            1,
            "the LIKE escape must still hold once combined with the tag filter"
        );
        assert_eq!(hits[0].id, matching.id);
    }

    #[tokio::test]
    async fn test_filter_visitor_stays_public_with_tags() {
        let pool = test_pool().await;
        let public_post = post_with(&pool, "public tagged", Visibility::Public).await;
        let hidden_post = post_with(&pool, "hidden tagged", Visibility::Hidden).await;
        assert!(set_post_tags(&pool, public_post.id, &["ink".to_string()]).await);
        assert!(set_post_tags(&pool, hidden_post.id, &["ink".to_string()]).await);

        let filter = tag_filter(&["ink"]);
        let visitor_hits = get_posts_page(&pool, &filter, 0, Viewer::Visitor).await;
        assert_eq!(visitor_hits.len(), 1);
        assert_eq!(visitor_hits[0].id, public_post.id);

        let admin_hits = get_posts_page(&pool, &filter, 0, Viewer::Admin).await;
        assert_eq!(admin_hits.len(), 2);
    }

    #[tokio::test]
    async fn test_filter_vis_subset() {
        let pool = test_pool().await;
        one_of_each(&pool).await; // public "shown", unlisted "linked", hidden "secret"

        let hidden_only = PostFilter {
            vis: Some(vec!["hidden".to_string()]),
            ..Default::default()
        };
        let hits = get_posts_page(&pool, &hidden_only, 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].caption, "secret");

        // Safety net for the self-review item: even if a `vis` subset reached
        // this function for a non-admin viewer — which Task 4's parser is
        // supposed to prevent — clause 1's `(?1 OR visibility = 'public')`
        // still wins, because `?1` is false for a visitor. No hidden row leaks.
        let visitor_attempt = get_posts_page(&pool, &hidden_only, 0, Viewer::Visitor).await;
        assert!(
            visitor_attempt.is_empty(),
            "a visitor must never see a non-public row, whatever vis is passed"
        );

        let public_and_unlisted = PostFilter {
            vis: Some(vec!["public".to_string(), "unlisted".to_string()]),
            ..Default::default()
        };
        let hits = get_posts_page(&pool, &public_and_unlisted, 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 2);
    }

    #[tokio::test]
    async fn test_filter_default_matches_slice2_behaviour() {
        let pool = test_pool().await;
        post_with(&pool, "shown", Visibility::Public).await;
        post_with(&pool, "secret", Visibility::Hidden).await;

        let filter = PostFilter::default();
        assert_eq!(
            get_posts_page(&pool, &filter, 0, Viewer::Visitor)
                .await
                .len(),
            1
        );
        assert_eq!(
            get_posts_page(&pool, &filter, 0, Viewer::Admin).await.len(),
            2
        );
    }

    #[tokio::test]
    async fn test_filter_keeps_n_plus_1_probe() {
        let pool = test_pool().await;
        for i in 0..22 {
            seed_caption(&pool, &format!("post {i}")).await;
        }
        let hits = get_posts_page(&pool, &PostFilter::default(), 0, Viewer::Admin).await;
        assert_eq!(hits.len(), 21);
    }

    /// Seeds 2 public posts tagged `ink`, 1 public post untagged, and 1 hidden
    /// post tagged `ink` — the shared scenario the next two tests both read.
    async fn seed_tag_and_vis_scenario(pool: &DbPool) {
        let public_a = post_with(pool, "public a", Visibility::Public).await;
        let public_b = post_with(pool, "public b", Visibility::Public).await;
        post_with(pool, "public untagged", Visibility::Public).await;
        let hidden = post_with(pool, "hidden tagged", Visibility::Hidden).await;
        assert!(set_post_tags(pool, public_a.id, &["ink".to_string()]).await);
        assert!(set_post_tags(pool, public_b.id, &["ink".to_string()]).await);
        assert!(set_post_tags(pool, hidden.id, &["ink".to_string()]).await);
    }

    #[tokio::test]
    async fn test_count_posts_reflects_tag_filter() {
        let pool = test_pool().await;
        seed_tag_and_vis_scenario(&pool).await;

        let filter = tag_filter(&["ink"]);
        let visitor_counts = count_posts(&pool, &filter, Viewer::Visitor).await;
        assert_eq!(visitor_counts.total, 2);

        let admin_counts = count_posts(&pool, &filter, Viewer::Admin).await;
        assert_eq!(admin_counts.total, 3);
        assert_eq!(admin_counts.hidden, 1);
    }

    #[tokio::test]
    async fn test_count_posts_reflects_vis_subset() {
        let pool = test_pool().await;
        seed_tag_and_vis_scenario(&pool).await;

        let filter = PostFilter {
            vis: Some(vec!["hidden".to_string()]),
            ..Default::default()
        };
        let counts = count_posts(&pool, &filter, Viewer::Admin).await;
        assert_eq!(counts.total, 1);
        assert_eq!(counts.public, 0);
    }

    // ── Sorting sessions ──────────────────────────────────────────────────

    async fn seed_sorting(pool: &DbPool, name: &str, steps: i64, by: UserId) -> i64 {
        insert_sorting_session(
            pool,
            name,
            "2026-08-19",
            steps,
            12,
            r#"{"manifest":[]}"#,
            by,
        )
        .await
        .unwrap()
    }

    /// **The IDOR test**, for sorting. Session ids are sequential and the board
    /// is reached by one, so the ids worth trying are the ones either side of
    /// your own.
    ///
    /// The step-state functions are the ones this really guards. They key on
    /// `session_id` alone once ownership is settled, so every one of them would
    /// compile, typecheck and pass a single-user test with the ownership check
    /// deleted — and another user's route would silently tick itself off.
    #[tokio::test]
    async fn test_sorting_session_addressed_by_id_is_not_reachable_by_another_user() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let victim = seed_sorting(&pool, "Stavanger", 3, OWNER).await;

        // Read: invisible, and the ticks with it.
        assert!(
            get_sorting_session(&pool, victim, alex).await.is_none(),
            "another user's session must not be readable by id"
        );
        assert!(get_sorting_session(&pool, victim, OWNER).await.is_some());

        // Load a crate onto their van: refused, and genuinely not written.
        assert!(
            !append_sorting_action(&pool, victim, action(1, 3), alex).await,
            "another user's board must not be changeable by id"
        );
        assert!(
            get_sorting_actions(&pool, victim, OWNER).await.is_empty(),
            "the refused action still reached the log"
        );

        // Undo their morning: refused, and their work survives.
        assert!(append_sorting_action(&pool, victim, action(1, 3), OWNER).await);
        assert!(!truncate_sorting_actions(&pool, victim, 1, alex).await);
        assert_eq!(get_sorting_actions(&pool, victim, OWNER).await.len(), 1);

        // Reset and delete: both refused, and the session is still there.
        assert!(!reset_sorting_actions(&pool, victim, alex).await);
        assert_eq!(get_sorting_actions(&pool, victim, OWNER).await.len(), 1);
        assert!(!delete_sorting_session(&pool, victim, alex).await);
        assert!(get_sorting_session(&pool, victim, OWNER).await.is_some());

        // The owner can still do all of it — the gate is ownership, not a
        // blanket refusal.
        assert!(reset_sorting_actions(&pool, victim, OWNER).await);
        assert!(delete_sorting_session(&pool, victim, OWNER).await);
        assert!(get_sorting_session(&pool, victim, OWNER).await.is_none());
    }

    /// A gloved double-tap, and a request the tablet retried because it never
    /// saw the reply, must both be no-ops that report success. Anything else
    /// shows an error for work that is already done — and, worse here, a second
    /// append would be a second push of the same crates.
    #[tokio::test]
    async fn test_the_same_sequence_number_lands_once() {
        let pool = test_pool().await;
        let id = seed_sorting(&pool, "Route", 5, OWNER).await;

        assert!(append_sorting_action(&pool, id, action(1, 3), OWNER).await);
        assert!(append_sorting_action(&pool, id, action(1, 3), OWNER).await);
        let log = get_sorting_actions(&pool, id, OWNER).await;
        assert_eq!(log.len(), 1, "the replay was stored a second time");

        // And the first one wins: a replay does not overwrite what is there,
        // so a stale retry cannot roll the board back.
        assert!(append_sorting_action(&pool, id, action(1, 99), OWNER).await);
        assert_eq!(get_sorting_actions(&pool, id, OWNER).await.len(), 1);
        assert_eq!(list_sorting_sessions(&pool, OWNER).await[0].crates_in, 3);
    }

    #[tokio::test]
    async fn test_the_log_comes_back_in_the_order_it_was_written() {
        // The board replays the last row and rebuilds its undo history from
        // the rest; out of order, undo walks back through somebody's morning
        // in the wrong direction.
        let pool = test_pool().await;
        let id = seed_sorting(&pool, "Route", 5, OWNER).await;
        for seq in [4, 1, 3] {
            assert!(append_sorting_action(&pool, id, action(seq, seq), OWNER).await);
        }
        let log = get_sorting_actions(&pool, id, OWNER).await;
        assert_eq!(log.iter().map(|a| a.seq).collect::<Vec<_>>(), vec![1, 3, 4]);
    }

    /// Undo drops the action and everything after it. Dropping only the named
    /// one would leave the board replaying a state the driver has walked back
    /// past, which is worse than not undoing at all.
    #[tokio::test]
    async fn test_truncating_takes_everything_from_that_point_on() {
        let pool = test_pool().await;
        let id = seed_sorting(&pool, "Route", 5, OWNER).await;
        for seq in 1..=4 {
            assert!(append_sorting_action(&pool, id, action(seq, seq), OWNER).await);
        }

        assert!(truncate_sorting_actions(&pool, id, 3, OWNER).await);
        let log = get_sorting_actions(&pool, id, OWNER).await;
        assert_eq!(log.iter().map(|a| a.seq).collect::<Vec<_>>(), vec![1, 2]);

        // Undoing the same point twice is quiet: the offline queue can replay
        // one, and an error there would be an error for work already done.
        assert!(truncate_sorting_actions(&pool, id, 3, OWNER).await);
        assert_eq!(get_sorting_actions(&pool, id, OWNER).await.len(), 2);
    }

    /// Action rows carry no user of their own, so a delete that leaves them
    /// behind is not merely untidy: sequence numbers restart at 1 for every
    /// session, so a later session could inherit a previous one's van.
    #[tokio::test]
    async fn test_deleting_a_session_takes_its_log_with_it() {
        let pool = test_pool().await;
        let id = seed_sorting(&pool, "Route", 3, OWNER).await;
        assert!(append_sorting_action(&pool, id, action(1, 2), OWNER).await);
        assert!(append_sorting_action(&pool, id, action(2, 5), OWNER).await);

        assert!(delete_sorting_session(&pool, id, OWNER).await);

        let orphans: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sorting_actions WHERE session_id = ?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(orphans, 0, "the log outlived its session");
    }

    /// A refused delete must not take the log either — clearing the children
    /// before proving ownership would let a guessed id wipe another user's
    /// morning without ever touching a row it was allowed to.
    #[tokio::test]
    async fn test_a_refused_delete_leaves_the_log_alone() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let id = seed_sorting(&pool, "Route", 3, OWNER).await;
        assert!(append_sorting_action(&pool, id, action(1, 2), OWNER).await);

        assert!(!delete_sorting_session(&pool, id, alex).await);
        assert_eq!(get_sorting_actions(&pool, id, OWNER).await.len(), 1);
    }

    /// The rules are the account's, not the session's: a driver who picks up a
    /// different tablet, or opens tomorrow's route, keeps their van.
    #[tokio::test]
    async fn test_rules_are_per_account_and_restore_removes_the_row() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;

        assert_eq!(get_sorting_rules(&pool, OWNER).await, None);
        assert!(save_sorting_rules(&pool, OWNER, Some(r#"{"v":1,"van":{"rows":7}}"#)).await);
        assert_eq!(
            get_sorting_rules(&pool, OWNER).await.as_deref(),
            Some(r#"{"v":1,"van":{"rows":7}}"#)
        );
        assert_eq!(
            get_sorting_rules(&pool, alex).await,
            None,
            "rules leaked between accounts"
        );

        // Saving again replaces rather than accumulating.
        assert!(save_sorting_rules(&pool, OWNER, Some(r#"{"v":1,"van":{"rows":9}}"#)).await);
        assert_eq!(
            get_sorting_rules(&pool, OWNER).await.as_deref(),
            Some(r#"{"v":1,"van":{"rows":9}}"#)
        );

        // Restore defaults deletes the row: storing today's defaults instead
        // would pin this driver to this build's numbers forever.
        assert!(save_sorting_rules(&pool, OWNER, None).await);
        assert_eq!(get_sorting_rules(&pool, OWNER).await, None);
    }

    /// One action for the log: `seq`, and the crate total it leaves behind.
    /// The payload is a board state only in shape — nothing at this layer reads
    /// into it, which is the point of storing it as one column.
    fn action(seq: i64, crates: i64) -> NewSortingAction<'static> {
        NewSortingAction {
            seq,
            kind: "push",
            payload: r#"{"van":{},"staged":{},"closed":{}}"#,
            crates,
            positions: seq,
        }
    }

    #[tokio::test]
    async fn test_session_list_is_per_user_and_carries_its_progress() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let mine = seed_sorting(&pool, "Stavanger", 4, OWNER).await;
        seed_sorting(&pool, "Theirs", 9, alex).await;

        assert!(append_sorting_action(&pool, mine, action(1, 3), OWNER).await);
        assert!(append_sorting_action(&pool, mine, action(2, 7), OWNER).await);

        let listed = list_sorting_sessions(&pool, OWNER).await;
        assert_eq!(listed.len(), 1, "another user's route was listed");
        assert_eq!(listed[0].route_name, "Stavanger");
        assert_eq!(listed[0].total_crates, 12);
        assert_eq!(listed[0].actions, 2);
        assert_eq!(
            listed[0].crates_in, 7,
            "the bar reads the last action, not the first or the sum"
        );

        // And the count is scoped to the session, not to the table.
        let theirs = list_sorting_sessions(&pool, alex).await;
        assert_eq!(theirs.len(), 1);
        assert_eq!(theirs[0].crates_in, 0);
        assert_eq!(theirs[0].actions, 0);
    }

    #[tokio::test]
    async fn test_sessions_list_newest_route_date_first() {
        let pool = test_pool().await;
        insert_sorting_session(&pool, "Older", "2026-08-01", 1, 1, "{}", OWNER)
            .await
            .unwrap();
        insert_sorting_session(&pool, "Newer", "2026-08-20", 1, 1, "{}", OWNER)
            .await
            .unwrap();
        let listed = list_sorting_sessions(&pool, OWNER).await;
        assert_eq!(listed[0].route_name, "Newer");
        assert_eq!(listed[1].route_name, "Older");
    }

    #[tokio::test]
    async fn test_payload_round_trips_byte_for_byte() {
        // The board hands this straight to the browser's JSON.parse, so
        // anything the column does to it lands on the tablet.
        let pool = test_pool().await;
        let payload =
            r#"{"session":{"routeName":"Sørlandet «A/S»"},"manifest":[{"customer":"Ø & Co"}]}"#;
        let id = insert_sorting_session(&pool, "Sørlandet", "2026-08-19", 0, 0, payload, OWNER)
            .await
            .unwrap();
        let back = get_sorting_session(&pool, id, OWNER).await.unwrap();
        assert_eq!(back.payload, payload);
    }

    // ── Blueprints ─────────────────────────────────────────────────────────

    async fn bp_project(pool: &DbPool, name: &str, by: UserId) -> i64 {
        match create_blueprint_project(pool, by, name).await {
            BlueprintNameOutcome::Done(id) => id,
            other => panic!("create project {name}: {other:?}"),
        }
    }

    async fn bp_plan(pool: &DbPool, project: i64, name: &str, by: UserId) -> i64 {
        match create_blueprint_plan(pool, project, by, name, "{}").await {
            BlueprintNameOutcome::Done(id) => id,
            other => panic!("create plan {name}: {other:?}"),
        }
    }

    /// A plan the validator accepts, with one machine: its counts are 1 node.
    const ONE_MACHINE: &str = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"m":{"kind":"machine","out":{"z":"T"}}},"wires":[]}},"layout":{}}"#;
    /// The same with a second machine and a wire that goes nowhere.
    const TWO_MACHINES: &str = r#"{"v":1,"root":"main","graphs":{"main":{"nodes":{"m":{"kind":"machine","out":{"z":"T"}},"n":{"kind":"machine","in":{"z":"T"}}},"wires":[["m.z","gone.x"]]}},"layout":{}}"#;

    const BROWSER: BlueprintAuthor = BlueprintAuthor::Browser;
    /// An AI's write. Every one gets a row of its own, so tests that count
    /// rows use it where coalescing would hide a duplicate.
    static AI: std::sync::LazyLock<BlueprintAuthor> =
        std::sync::LazyLock::new(|| BlueprintAuthor::Token {
            id: 7,
            label: "laptop".into(),
        });

    /// A plan's revision rows as the table holds them, oldest first:
    /// `(rev, author, payload)`.
    async fn bp_revisions(pool: &DbPool, plan: i64) -> Vec<(i64, String, String)> {
        sqlx::query_as(
            "SELECT rev, author, payload FROM blueprint_revisions WHERE plan_id = ? ORDER BY rev",
        )
        .bind(plan)
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// Moves a plan's newest revision into the past, as if its last save had
    /// been that long ago. SQLite modifier syntax: `-11 minutes`.
    async fn bp_backdate(pool: &DbPool, plan: i64, by: &str) {
        sqlx::query(
            "UPDATE blueprint_revisions SET updated_at = datetime('now', ?)
             WHERE plan_id = ? AND rev = (SELECT MAX(rev) FROM blueprint_revisions WHERE plan_id = ?)",
        )
        .bind(by)
        .bind(plan)
        .bind(plan)
        .execute(pool)
        .await
        .unwrap();
    }

    /// The save is one compare-and-set. Two saves that both started from rev 1
    /// cannot both land: the second learns the rev that beat it and changes
    /// nothing. That is the whole of what keeps last-write-wins out.
    #[tokio::test]
    async fn test_blueprint_save_is_compare_and_set_on_rev() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;

        assert_eq!(
            save_blueprint_plan(&pool, p, id, OWNER, "first", 1, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Saved(2)
        );
        // The same starting rev again: refused, and told rev 2 is current.
        assert_eq!(
            save_blueprint_plan(&pool, p, id, OWNER, "second", 1, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Stale(2)
        );
        let plan = get_blueprint_plan(&pool, p, id, OWNER).await.unwrap();
        assert_eq!(
            (plan.payload.as_str(), plan.rev),
            ("first", 2),
            "the stale save wrote"
        );
        // A rev from the future is just as stale.
        assert_eq!(
            save_blueprint_plan(&pool, p, id, OWNER, "x", 9, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Stale(2)
        );
        assert_eq!(
            save_blueprint_plan(&pool, p, id, OWNER, "third", 2, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Saved(3)
        );
        assert_eq!(
            save_blueprint_plan(&pool, p, 999, OWNER, "x", 1, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Missing
        );
    }

    /// Two saves racing from the same rev, really concurrently: exactly one
    /// lands. A read-then-write would let both through.
    #[tokio::test]
    async fn test_blueprint_saves_racing_from_one_rev_land_once() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        let mut tasks = Vec::new();
        for i in 0..8 {
            let pool = pool.clone();
            tasks.push(tokio::spawn(async move {
                save_blueprint_plan(
                    &pool,
                    p,
                    id,
                    OWNER,
                    &format!("writer {i}"),
                    1,
                    &BlueprintAuthor::Browser,
                )
                .await
            }));
        }
        let mut saved = 0;
        for t in tasks {
            match t.await.unwrap() {
                BlueprintSaveOutcome::Saved(2) => saved += 1,
                BlueprintSaveOutcome::Stale(2) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(saved, 1);
        assert_eq!(
            get_blueprint_plan(&pool, p, id, OWNER).await.unwrap().rev,
            2
        );
    }

    /// The same race, counting revisions. Every writer is an AI, so each
    /// would add a row of its own if it got as far as writing one: eight
    /// writers from one rev leave one Saved, seven Stale, and exactly one new
    /// revision, holding the winner's payload.
    #[tokio::test]
    async fn test_racing_blueprint_saves_leave_exactly_one_revision() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        assert_eq!(bp_revisions(&pool, id).await.len(), 1, "rev 1's revision");
        let mut tasks = Vec::new();
        for i in 0..8 {
            let pool = pool.clone();
            tasks.push(tokio::spawn(async move {
                let author = BlueprintAuthor::Token {
                    id: i,
                    label: format!("writer {i}"),
                };
                save_blueprint_plan(&pool, p, id, OWNER, &format!("writer {i}"), 1, &author).await
            }));
        }
        let (mut saved, mut stale) = (0, 0);
        for t in tasks {
            match t.await.unwrap() {
                BlueprintSaveOutcome::Saved(2) => saved += 1,
                BlueprintSaveOutcome::Stale(2) => stale += 1,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!((saved, stale), (1, 7));
        let plan = get_blueprint_plan(&pool, p, id, OWNER).await.unwrap();
        let rows = bp_revisions(&pool, id).await;
        assert_eq!(rows.len(), 2, "one new revision, not one per writer");
        assert_eq!(rows[1], (2, "token".to_string(), plan.payload.clone()));
        // And it names the writer whose payload landed, nobody else.
        let listed = list_blueprint_revisions(&pool, p, id, OWNER).await;
        assert_eq!(listed[0].author.label(), plan.payload);
    }

    // ── Blueprint revisions ─────────────────────────────────────────────────

    /// A new plan starts with a revision for rev 1, written with the plan.
    #[tokio::test]
    async fn test_a_new_blueprint_plan_has_its_rev_1_revision() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let BlueprintNameOutcome::Done(id) =
            create_blueprint_plan(&pool, p, OWNER, "flow", ONE_MACHINE).await
        else {
            panic!("no plan")
        };
        assert_eq!(
            bp_revisions(&pool, id).await,
            [(1, "browser".to_string(), ONE_MACHINE.to_string())]
        );
        let listed = list_blueprint_revisions(&pool, p, id, OWNER).await;
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].rev, listed[0].summary.nodes), (1, 1));
        assert_eq!(listed[0].author, BlueprintAuthor::Browser);

        // A plan that was refused (the name is taken, the project is not
        // theirs) leaves no revision behind.
        let all = |pool: DbPool| async move {
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM blueprint_revisions")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        assert_eq!(
            create_blueprint_plan(&pool, p, OWNER, "flow", ONE_MACHINE).await,
            BlueprintNameOutcome::Taken
        );
        assert_eq!(
            create_blueprint_plan(&pool, p, UserId(99), "theirs", ONE_MACHINE).await,
            BlueprintNameOutcome::Missing
        );
        assert_eq!(all(pool.clone()).await, 1);
    }

    /// Every save that lands writes exactly one revision at its rev, with the
    /// payload and the counts of what was saved. A stale save writes none.
    #[tokio::test]
    async fn test_a_save_that_lands_writes_one_revision_and_a_stale_one_none() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;

        let saved = save_blueprint_plan(&pool, p, id, OWNER, ONE_MACHINE, 1, &AI).await;
        assert_eq!(saved, BlueprintSaveOutcome::Saved(2));
        let saved = save_blueprint_plan(&pool, p, id, OWNER, TWO_MACHINES, 2, &AI).await;
        assert_eq!(saved, BlueprintSaveOutcome::Saved(3));
        let rows = bp_revisions(&pool, id).await;
        assert_eq!(
            rows.iter().map(|r| (r.0, r.2.as_str())).collect::<Vec<_>>(),
            [(1, "{}"), (2, ONE_MACHINE), (3, TWO_MACHINES)]
        );
        let listed = list_blueprint_revisions(&pool, p, id, OWNER).await;
        assert_eq!(
            listed.iter().map(|r| r.rev).collect::<Vec<_>>(),
            [3, 2, 1],
            "newest first"
        );
        let s = listed[0].summary;
        assert_eq!((s.nodes, s.wires, s.dangling, s.mismatch), (2, 1, 1, 0));
        assert_eq!(listed[1].summary.nodes, 1);

        // Stale, from the past and from the future, by either kind of writer:
        // refused, and the history is exactly what it was.
        for (rev, author) in [(1, &*AI), (2, &BROWSER), (9, &*AI)] {
            let refused = save_blueprint_plan(&pool, p, id, OWNER, "{}", rev, author).await;
            assert_eq!(refused, BlueprintSaveOutcome::Stale(3));
        }
        // Not the owner's, and not there at all.
        for (user, plan) in [(UserId(99), id), (OWNER, 999)] {
            let refused = save_blueprint_plan(&pool, p, plan, user, "{}", 3, &AI).await;
            assert_eq!(refused, BlueprintSaveOutcome::Missing);
        }
        assert_eq!(bp_revisions(&pool, id).await, rows);
    }

    /// The revision is written in the save's own transaction: when it cannot
    /// be written, the compare-and-set that had already matched is undone
    /// with it. A row planted at the plan's next rev makes the revision's
    /// INSERT fail on UNIQUE (plan_id, rev), for every kind of writer.
    #[tokio::test]
    async fn test_a_save_whose_revision_cannot_be_written_changes_nothing() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        let saved = save_blueprint_plan(&pool, p, id, OWNER, ONE_MACHINE, 1, &AI).await;
        assert_eq!(
            saved,
            BlueprintSaveOutcome::Saved(2),
            "the positive control"
        );

        // Planted as a token's row, so a browser save cannot take it for the
        // run it is continuing and has to insert, as the other two always do.
        sqlx::query(
            "INSERT INTO blueprint_revisions (plan_id, rev, payload, author)
             VALUES (?, 3, 'planted', 'token')",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let before = bp_revisions(&pool, id).await;
        assert_eq!(before.len(), 3);

        let revert = BlueprintAuthor::Revert { of_rev: 1 };
        for author in [&*AI, &BROWSER, &revert] {
            let refused = save_blueprint_plan(&pool, p, id, OWNER, TWO_MACHINES, 2, author).await;
            assert_ne!(refused, BlueprintSaveOutcome::Saved(3), "{author:?}");
            let plan = get_blueprint_plan(&pool, p, id, OWNER).await.unwrap();
            assert_eq!(
                (plan.rev, plan.payload.as_str()),
                (2, ONE_MACHINE),
                "{author:?}: the plan's write was rolled back"
            );
            assert_eq!(bp_revisions(&pool, id).await, before, "{author:?}");
        }

        // Nothing was left locked or half done: with the planted row gone,
        // the same save lands and has its one revision.
        sqlx::query("DELETE FROM blueprint_revisions WHERE plan_id = ? AND rev = 3")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let saved = save_blueprint_plan(&pool, p, id, OWNER, TWO_MACHINES, 2, &AI).await;
        assert_eq!(saved, BlueprintSaveOutcome::Saved(3));
        assert_eq!(
            bp_revisions(&pool, id).await[2],
            (3, "token".to_string(), TWO_MACHINES.to_string())
        );
    }

    /// The editor autosaves after every edit. Browser saves within ten
    /// minutes of each other are one row, whose rev, payload, counts and
    /// updated time move while its created time stays where the run began.
    #[tokio::test]
    async fn test_browser_saves_inside_ten_minutes_share_one_revision_row() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        // End rev 1's own run, so the run under test starts on a fresh row.
        bp_backdate(&pool, id, "-11 minutes").await;

        let saved = save_blueprint_plan(&pool, p, id, OWNER, ONE_MACHINE, 1, &BROWSER).await;
        assert_eq!(saved, BlueprintSaveOutcome::Saved(2));
        assert_eq!(bp_revisions(&pool, id).await.len(), 2, "a new run");
        // Nine minutes on, the next save: still the same run.
        sqlx::query(
            "UPDATE blueprint_revisions
             SET created_at = datetime('now', '-9 minutes'), updated_at = datetime('now', '-9 minutes')
             WHERE plan_id = ? AND rev = 2",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        let began = list_blueprint_revisions(&pool, p, id, OWNER).await[0].clone();

        let saved = save_blueprint_plan(&pool, p, id, OWNER, TWO_MACHINES, 2, &BROWSER).await;
        assert_eq!(saved, BlueprintSaveOutcome::Saved(3));
        let rows = bp_revisions(&pool, id).await;
        assert_eq!(rows.len(), 2, "the save moved the run's row; it added none");
        assert_eq!(
            rows[1],
            (3, "browser".to_string(), TWO_MACHINES.to_string())
        );
        let now = list_blueprint_revisions(&pool, p, id, OWNER).await[0].clone();
        assert_eq!((began.summary.nodes, now.summary.nodes), (1, 2));
        assert_eq!(now.summary.dangling, 1);
        assert_eq!(now.created_at, began.created_at, "the run began then");
        assert!(now.updated_at > began.updated_at, "and was last saved now");
        // Rev 2 is no longer in the history: the run holds only its latest.
        assert!(get_blueprint_revision_payload(&pool, p, id, OWNER, 2)
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            get_blueprint_revision_payload(&pool, p, id, OWNER, 3)
                .await
                .unwrap()
                .as_deref(),
            Some(TWO_MACHINES)
        );
    }

    /// What ends a run: more than ten minutes since its last save, an AI
    /// write, a revert. The browser save after any of them starts a new row.
    #[tokio::test]
    async fn test_a_browser_save_after_a_pause_an_ai_write_or_a_revert_starts_a_new_row() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        let authors = |pool: DbPool| async move {
            bp_revisions(&pool, id)
                .await
                .into_iter()
                .map(|r| (r.0, r.1))
                .collect::<Vec<_>>()
        };
        let own = |rev: i64, who: &str| (rev, who.to_string());

        // The positive control: straight after the plan was made, the first
        // browser save continues rev 1's row.
        save_blueprint_plan(&pool, p, id, OWNER, "a", 1, &BROWSER).await;
        assert_eq!(authors(pool.clone()).await, [own(2, "browser")]);

        // More than ten minutes later.
        bp_backdate(&pool, id, "-11 minutes").await;
        save_blueprint_plan(&pool, p, id, OWNER, "b", 2, &BROWSER).await;
        assert_eq!(
            authors(pool.clone()).await,
            [own(2, "browser"), own(3, "browser")]
        );

        // After an AI write: the AI's row is its own, and so is the next.
        save_blueprint_plan(&pool, p, id, OWNER, "c", 3, &AI).await;
        save_blueprint_plan(&pool, p, id, OWNER, "d", 4, &BROWSER).await;
        // After a revert, likewise.
        let revert = BlueprintAuthor::Revert { of_rev: 2 };
        save_blueprint_plan(&pool, p, id, OWNER, "a", 5, &revert).await;
        save_blueprint_plan(&pool, p, id, OWNER, "e", 6, &BROWSER).await;
        assert_eq!(
            authors(pool.clone()).await,
            [
                own(2, "browser"),
                own(3, "browser"),
                own(4, "token"),
                own(5, "browser"),
                own(6, "revert"),
                own(7, "browser"),
            ]
        );
        // Two AI writes in a row never share one, however close together.
        save_blueprint_plan(&pool, p, id, OWNER, "f", 7, &AI).await;
        save_blueprint_plan(&pool, p, id, OWNER, "g", 8, &AI).await;
        assert_eq!(authors(pool.clone()).await.len(), 8);
        let listed = list_blueprint_revisions(&pool, p, id, OWNER).await;
        assert_eq!(listed[2].author.label(), "browser");
        assert_eq!(listed[3].author.label(), "revert of rev 2");
        assert_eq!(
            latest_blueprint_author(&pool, p, id, OWNER).await,
            Some(AI.clone())
        );
    }

    /// An AI's revision carries the token's id and its label, copied onto the
    /// row: revoking the token afterwards changes nothing the history says.
    #[tokio::test]
    async fn test_an_ai_revision_names_its_token_even_after_the_token_is_revoked() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        let token = create_blueprint_token(
            &pool,
            OWNER,
            "claude-laptop",
            "bp_abcde",
            "hash",
            TokenScope::Write,
            PlanReach::All,
        )
        .await
        .unwrap()
        .unwrap();
        let author = BlueprintAuthor::Token {
            id: token,
            label: "claude-laptop".into(),
        };
        save_blueprint_plan(&pool, p, id, OWNER, ONE_MACHINE, 1, &author).await;

        let read = |pool: DbPool| async move {
            list_blueprint_revisions(&pool, p, id, OWNER).await[0]
                .author
                .clone()
        };
        assert_eq!(read(pool.clone()).await, author);
        let row: (Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT token_id, token_label FROM blueprint_revisions WHERE plan_id = ? AND rev = 2",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row, (Some(token), Some("claude-laptop".to_string())));

        assert!(revoke_blueprint_token(&pool, token, OWNER).await.unwrap());
        assert!(
            use_blueprint_token(&pool, "hash").await.unwrap().is_none(),
            "revoked"
        );
        assert_eq!(
            read(pool.clone()).await,
            author,
            "the history still names it"
        );
        assert_eq!(read(pool.clone()).await.label(), "claude-laptop");
    }

    /// Deleting a plan deletes its revisions, deleting a project those of
    /// every plan in it, and neither touches anyone else's.
    #[tokio::test]
    async fn test_deleting_a_blueprint_plan_or_project_deletes_only_its_revisions() {
        let pool = test_pool().await;
        let a = bp_project(&pool, "a", OWNER).await;
        let b = bp_project(&pool, "b", OWNER).await;
        let one = bp_plan(&pool, a, "one", OWNER).await;
        let two = bp_plan(&pool, a, "two", OWNER).await;
        let kept = bp_plan(&pool, b, "kept", OWNER).await;
        for plan in [(a, one), (a, two), (b, kept)] {
            let saved = save_blueprint_plan(&pool, plan.0, plan.1, OWNER, "x", 1, &AI).await;
            assert_eq!(saved, BlueprintSaveOutcome::Saved(2));
        }
        let count = |pool: DbPool, plan: i64| async move { bp_revisions(&pool, plan).await.len() };
        assert_eq!(count(pool.clone(), one).await, 2, "the positive control");

        // Not theirs, or the wrong project: nothing is deleted.
        assert!(!delete_blueprint_plan(&pool, a, one, UserId(99)).await);
        assert!(!delete_blueprint_plan(&pool, b, one, OWNER).await);
        assert!(!delete_blueprint_project(&pool, a, UserId(99)).await);
        assert_eq!(count(pool.clone(), one).await, 2);

        assert!(delete_blueprint_plan(&pool, a, one, OWNER).await);
        assert_eq!(count(pool.clone(), one).await, 0);
        assert_eq!(count(pool.clone(), two).await, 2);
        assert_eq!(count(pool.clone(), kept).await, 2);

        assert!(delete_blueprint_project(&pool, a, OWNER).await);
        assert_eq!(count(pool.clone(), two).await, 0);
        assert_eq!(count(pool.clone(), kept).await, 2, "another project's plan");
    }

    /// `scripts/seed-blueprints.sql` is loaded by hand into a dev database,
    /// sometimes twice. Each run leaves every seeded plan at rev 1 with
    /// exactly one revision, and the history can count it.
    #[tokio::test]
    async fn test_the_seed_script_reruns_and_leaves_each_plan_one_revision() {
        let pool = test_pool().await;
        for run in 1..=2 {
            sqlx::raw_sql(include_str!("../scripts/seed-blueprints.sql"))
                .execute(&pool)
                .await
                .unwrap();
            let plans = list_blueprint_plans(&pool, OWNER).await;
            assert_eq!(plans.len(), 6, "run {run}");
            for plan in &plans {
                let stored = get_blueprint_plan(&pool, plan.project_id, plan.id, OWNER)
                    .await
                    .unwrap();
                assert!(
                    crate::blueprint_doc::parse(&stored.payload).is_ok(),
                    "{} is a plan the editor can save",
                    plan.name
                );
                let revs = list_blueprint_revisions(&pool, plan.project_id, plan.id, OWNER).await;
                assert_eq!(revs.len(), 1, "{} on run {run}", plan.name);
                assert_eq!((revs[0].rev, plan.rev), (1, 1), "{}", plan.name);
            }
            let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM blueprint_revisions")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(total, 6, "the first run's revisions went with its plans");
            let flow = plans.iter().find(|p| p.name == "request-flow").unwrap();
            let revs = list_blueprint_revisions(&pool, flow.project_id, flow.id, OWNER).await;
            let s = revs[0].summary;
            assert_eq!((s.nodes, s.wires, s.dangling, s.mismatch), (11, 14, 1, 1));
            // The four-group plan: thirty machines, their groups first seen
            // in the order the frames stand side by side.
            let loader = plans.iter().find(|p| p.name == "plugin-loader").unwrap();
            let stored = get_blueprint_plan(&pool, loader.project_id, loader.id, OWNER)
                .await
                .unwrap();
            let doc = crate::blueprint_doc::parse(&stored.payload).unwrap();
            let mut groups: Vec<&str> = Vec::new();
            for node in doc.graphs["main"].nodes.values() {
                let g = node.group().expect("every machine has a group");
                if !groups.contains(&g) {
                    groups.push(g);
                }
            }
            assert_eq!(doc.graphs["main"].nodes.len(), 30);
            assert_eq!(groups, ["now", "new", "walk", "decisions"]);
        }
    }

    /// Revisions are reached through the plan's project, like the plan: for
    /// another user, or under the wrong project, they do not exist.
    #[tokio::test]
    async fn test_blueprint_revisions_are_not_reachable_by_another_user() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        let other = UserId(create_user(&pool, "sam", "hash").await.unwrap());
        let theirs = bp_project(&pool, "theirs", other).await;

        // The positive control: the owner reaches all three.
        assert_eq!(list_blueprint_revisions(&pool, p, id, OWNER).await.len(), 1);
        assert!(get_blueprint_revision_payload(&pool, p, id, OWNER, 1)
            .await
            .unwrap()
            .is_some());
        assert!(latest_blueprint_author(&pool, p, id, OWNER).await.is_some());

        // As another user, and as the owner through a project it is not in.
        for (project, user) in [(p, other), (theirs, other), (theirs, OWNER)] {
            assert!(list_blueprint_revisions(&pool, project, id, user)
                .await
                .is_empty());
            assert!(get_blueprint_revision_payload(&pool, project, id, user, 1)
                .await
                .unwrap()
                .is_none());
            assert!(latest_blueprint_author(&pool, project, id, user)
                .await
                .is_none());
        }
    }

    /// Every way into a plan or project by id, as another user: each one
    /// answers like the id does not exist, and changes nothing.
    #[tokio::test]
    async fn test_blueprints_addressed_by_id_are_not_reachable_by_another_user() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;

        assert!(list_blueprint_projects(&pool, alex).await.is_empty());
        assert!(list_blueprint_plans(&pool, alex).await.is_empty());
        assert!(get_blueprint_project(&pool, p, alex).await.is_none());
        assert!(get_blueprint_plan(&pool, p, id, alex).await.is_none());
        assert_eq!(
            save_blueprint_plan(&pool, p, id, alex, "theirs", 1, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Missing,
            "a stale/fresh answer would confirm the plan exists"
        );
        assert_eq!(
            create_blueprint_plan(&pool, p, alex, "planted", "{}").await,
            BlueprintNameOutcome::Missing
        );
        assert_eq!(
            rename_blueprint_project(&pool, p, alex, "mine").await,
            BlueprintNameOutcome::Missing
        );
        assert_eq!(
            rename_blueprint_plan(&pool, p, id, alex, "mine").await,
            BlueprintNameOutcome::Missing
        );
        assert!(!delete_blueprint_plan(&pool, p, id, alex).await);
        assert!(!delete_blueprint_project(&pool, p, alex).await);

        let plan = get_blueprint_plan(&pool, p, id, OWNER).await.unwrap();
        assert_eq!(
            (plan.name.as_str(), plan.rev, plan.payload.as_str()),
            ("flow", 1, "{}")
        );
        assert_eq!(list_blueprint_projects(&pool, OWNER).await[0].name, "site");
        assert_eq!(list_blueprint_plans(&pool, OWNER).await.len(), 1);
    }

    /// A plan id under the wrong project is not found, even for its owner:
    /// the URL names both, and both have to agree.
    #[tokio::test]
    async fn test_blueprint_plan_must_be_in_the_named_project() {
        let pool = test_pool().await;
        let a = bp_project(&pool, "a", OWNER).await;
        let b = bp_project(&pool, "b", OWNER).await;
        let id = bp_plan(&pool, a, "flow", OWNER).await;
        assert!(get_blueprint_plan(&pool, b, id, OWNER).await.is_none());
        assert_eq!(
            save_blueprint_plan(&pool, b, id, OWNER, "x", 1, &BlueprintAuthor::Browser).await,
            BlueprintSaveOutcome::Missing
        );
        assert!(!delete_blueprint_plan(&pool, b, id, OWNER).await);
        assert!(get_blueprint_plan(&pool, a, id, OWNER).await.is_some());
    }

    #[tokio::test]
    async fn test_blueprint_names_are_unique_within_their_parent() {
        let pool = test_pool().await;
        let alex = other_user(&pool, "alex").await;
        let a = bp_project(&pool, "site", OWNER).await;
        assert_eq!(
            create_blueprint_project(&pool, OWNER, "site").await,
            BlueprintNameOutcome::Taken
        );
        // Another user's namespace is their own.
        bp_project(&pool, "site", alex).await;
        let b = bp_project(&pool, "other", OWNER).await;
        assert_eq!(
            rename_blueprint_project(&pool, b, OWNER, "site").await,
            BlueprintNameOutcome::Taken
        );
        bp_plan(&pool, a, "flow", OWNER).await;
        assert_eq!(
            create_blueprint_plan(&pool, a, OWNER, "flow", "{}").await,
            BlueprintNameOutcome::Taken
        );
        // The same plan name in another project is fine.
        let other = bp_plan(&pool, b, "flow", OWNER).await;
        bp_plan(&pool, b, "ingest", OWNER).await;
        assert_eq!(
            rename_blueprint_plan(&pool, b, other, OWNER, "ingest").await,
            BlueprintNameOutcome::Taken
        );
        let projects = list_blueprint_projects(&pool, OWNER).await;
        assert_eq!(
            projects
                .iter()
                .map(|p| (p.name.as_str(), p.plans))
                .collect::<Vec<_>>(),
            [("other", 2), ("site", 1)]
        );
    }

    #[tokio::test]
    async fn test_deleting_a_blueprint_project_deletes_only_its_plans() {
        let pool = test_pool().await;
        let a = bp_project(&pool, "a", OWNER).await;
        let b = bp_project(&pool, "b", OWNER).await;
        bp_plan(&pool, a, "one", OWNER).await;
        bp_plan(&pool, a, "two", OWNER).await;
        let kept = bp_plan(&pool, b, "kept", OWNER).await;
        assert!(delete_blueprint_project(&pool, a, OWNER).await);
        let left = list_blueprint_plans(&pool, OWNER).await;
        assert_eq!(left.iter().map(|p| p.id).collect::<Vec<_>>(), [kept]);
        assert!(!delete_blueprint_project(&pool, a, OWNER).await, "twice");
    }

    // ── Blueprint tokens ────────────────────────────────────────────────────

    async fn bp_token(pool: &DbPool, user: UserId, hash: &str, reach: PlanReach) -> Option<i64> {
        create_blueprint_token(
            pool,
            user,
            "label",
            "bp_abcde",
            hash,
            TokenScope::Read,
            reach,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn test_blueprint_token_lookup_is_by_hash_and_only_while_live() {
        let pool = test_pool().await;
        let id = bp_token(&pool, OWNER, "hash-one", PlanReach::All)
            .await
            .unwrap();
        let found = use_blueprint_token(&pool, "hash-one")
            .await
            .unwrap()
            .unwrap();
        assert_eq!((found.id, found.user_id), (id, OWNER.get()));
        assert_eq!(found.scope, TokenScope::Read);
        assert_eq!(found.reach, PlanReach::All);
        assert!(use_blueprint_token(&pool, "hash-two")
            .await
            .unwrap()
            .is_none());
        assert!(use_blueprint_token(&pool, "").await.unwrap().is_none());

        assert!(revoke_blueprint_token(&pool, id, OWNER).await.unwrap());
        assert!(use_blueprint_token(&pool, "hash-one")
            .await
            .unwrap()
            .is_none());
        // The row is kept, and a second revoke keeps the first time.
        let first = list_blueprint_tokens(&pool, OWNER).await[0]
            .revoked_at
            .clone();
        assert!(first.is_some());
        assert!(revoke_blueprint_token(&pool, id, OWNER).await.unwrap());
        assert_eq!(
            list_blueprint_tokens(&pool, OWNER).await[0].revoked_at,
            first
        );
    }

    /// Two tokens can never share a hash: the lookup would not know whose
    /// scope to apply.
    #[tokio::test]
    async fn test_blueprint_token_hashes_are_unique() {
        let pool = test_pool().await;
        assert!(bp_token(&pool, OWNER, "same", PlanReach::All)
            .await
            .is_some());
        // The UNIQUE index refuses the second, and the refusal is an error,
        // which the mint reports as "could not save that", not a token.
        let again = create_blueprint_token(
            &pool,
            OWNER,
            "label",
            "bp_abcde",
            "same",
            TokenScope::Read,
            PlanReach::All,
        )
        .await;
        assert!(again.is_err(), "{again:?}");
        assert_eq!(list_blueprint_tokens(&pool, OWNER).await.len(), 1);
    }

    /// A token can be scoped only to a plan of the user minting it. The check
    /// is in the INSERT, so a guessed plan id stores nothing.
    #[tokio::test]
    async fn test_blueprint_token_can_only_be_scoped_to_your_own_plan() {
        let pool = test_pool().await;
        let alex = UserId(create_user(&pool, "alex", "hash").await.unwrap());
        let p = bp_project(&pool, "site", OWNER).await;
        let plan = bp_plan(&pool, p, "flow", OWNER).await;

        assert!(bp_token(&pool, OWNER, "mine", PlanReach::Only(plan))
            .await
            .is_some());
        assert!(bp_token(&pool, alex, "theirs", PlanReach::Only(plan))
            .await
            .is_none());
        assert!(bp_token(&pool, OWNER, "nothing", PlanReach::Only(999))
            .await
            .is_none());
        assert!(list_blueprint_tokens(&pool, alex).await.is_empty());
        let mine = list_blueprint_tokens(&pool, OWNER).await;
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].plan_name.as_deref(), Some("site / flow"));
    }

    #[tokio::test]
    async fn test_blueprint_tokens_are_listed_and_revoked_only_by_their_user() {
        let pool = test_pool().await;
        let alex = UserId(create_user(&pool, "alex", "hash").await.unwrap());
        let id = bp_token(&pool, OWNER, "mine", PlanReach::All)
            .await
            .unwrap();
        assert!(list_blueprint_tokens(&pool, alex).await.is_empty());
        assert!(!revoke_blueprint_token(&pool, id, alex).await.unwrap());
        assert!(list_blueprint_tokens(&pool, OWNER).await[0]
            .revoked_at
            .is_none());
        assert!(use_blueprint_token(&pool, "mine").await.unwrap().is_some());
    }

    /// The by-name reads take the user and the reach, and both bind: another
    /// user's names find nothing, and `Only` finds its one plan and no other.
    #[tokio::test]
    async fn test_blueprint_reads_by_name_are_scoped_by_user_and_reach() {
        let pool = test_pool().await;
        let alex = UserId(create_user(&pool, "alex", "hash").await.unwrap());
        let p = bp_project(&pool, "site", OWNER).await;
        let flow = bp_plan(&pool, p, "flow", OWNER).await;
        let notes = bp_plan(&pool, p, "notes", OWNER).await;
        let all = PlanReach::All;
        let only = PlanReach::Only(notes);

        // Positive controls: the owner, reaching everything.
        let got = get_blueprint_plan_by_name(&pool, OWNER, "site", "flow", all)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((got.project_id, got.plan_id, got.rev), (p, flow, 1));
        let names = |plans: Vec<BlueprintNamedPlan>| {
            plans.into_iter().map(|pl| pl.name).collect::<Vec<_>>()
        };
        assert_eq!(
            names(
                list_blueprint_plans_by_name(&pool, OWNER, "site", all)
                    .await
                    .unwrap()
            ),
            ["flow", "notes"]
        );
        assert_eq!(
            list_blueprint_plans_reached(&pool, OWNER, all)
                .await
                .unwrap()
                .len(),
            2
        );

        // One plan only.
        assert!(
            get_blueprint_plan_by_name(&pool, OWNER, "site", "flow", only)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            get_blueprint_plan_by_name(&pool, OWNER, "site", "notes", only)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            names(
                list_blueprint_plans_by_name(&pool, OWNER, "site", only)
                    .await
                    .unwrap()
            ),
            ["notes"]
        );
        let reached = list_blueprint_plans_reached(&pool, OWNER, only)
            .await
            .unwrap();
        assert_eq!(reached.len(), 1);
        assert_eq!(
            (reached[0].project.as_str(), reached[0].name.as_str()),
            ("site", "notes")
        );

        // Another user, same names, either reach.
        for reach in [all, only] {
            assert!(
                get_blueprint_plan_by_name(&pool, alex, "site", "notes", reach)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(list_blueprint_plans_by_name(&pool, alex, "site", reach)
                .await
                .unwrap()
                .is_empty());
            assert!(list_blueprint_plans_reached(&pool, alex, reach)
                .await
                .unwrap()
                .is_empty());
        }

        // A plan under the wrong project's name.
        bp_project(&pool, "other", OWNER).await;
        assert!(
            get_blueprint_plan_by_name(&pool, OWNER, "other", "flow", all)
                .await
                .unwrap()
                .is_none()
        );
    }

    // ── Blueprints: reads that are reads, and errors that are errors ───────

    /// A file database (the lock below needs two connections) whose pool
    /// waits at most 200 ms for a lock.
    async fn file_pool(name: &str) -> (DbPool, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "bp-{name}-{}-{}.db",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let options = SqliteConnectOptions::from_str(&format!("sqlite:{}", path.display()))
            .unwrap()
            .create_if_missing(true)
            .busy_timeout(std::time::Duration::from_millis(200));
        let pool = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .unwrap();
        run_migrations(&pool).await;
        (pool, path)
    }

    /// The token check reads. While another connection holds the write lock,
    /// a token is still let in, fresh or due a touch, and the touch it is
    /// due fails quietly rather than failing the request.
    #[tokio::test]
    async fn test_a_token_is_looked_up_without_the_write_lock() {
        use sqlx::Connection;
        let (pool, path) = file_pool("lock").await;
        bp_token(&pool, OWNER, "fresh", PlanReach::All)
            .await
            .unwrap();
        bp_token(&pool, OWNER, "due", PlanReach::All).await.unwrap();
        assert!(use_blueprint_token(&pool, "fresh").await.unwrap().is_some());

        let mut writer = sqlx::SqliteConnection::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut writer)
            .await
            .unwrap();
        sqlx::query("UPDATE users SET name = name")
            .execute(&mut writer)
            .await
            .unwrap();

        assert!(use_blueprint_token(&pool, "fresh").await.unwrap().is_some());
        // A token due its touch is let in without waiting for the lock: the
        // touch is not the request's to wait for (this pool would wait 200 ms).
        let t = std::time::Instant::now();
        assert!(use_blueprint_token(&pool, "due").await.unwrap().is_some());
        assert!(
            t.elapsed() < std::time::Duration::from_millis(150),
            "{:?}",
            t.elapsed()
        );
        assert!(use_blueprint_token(&pool, "nope").await.unwrap().is_none());

        sqlx::query("ROLLBACK").execute(&mut writer).await.unwrap();
        drop(writer);
        pool.close().await;
        let _ = std::fs::remove_file(&path);
    }

    /// The touch runs in a task of its own; this gives it time to land.
    async fn touch_settles() {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    /// `last_used_at` is written at most once a minute per token.
    #[tokio::test]
    async fn test_last_used_is_touched_at_most_once_a_minute() {
        let pool = test_pool().await;
        let id = bp_token(&pool, OWNER, "t", PlanReach::All).await.unwrap();
        let last = || async {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT last_used_at FROM blueprint_tokens WHERE id = ?",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let set = |at: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query(&format!(
                    "UPDATE blueprint_tokens SET last_used_at = {at} WHERE id = ?"
                ))
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        // A due token is touched by a request, or (when another touch is
        // out: one at a time, process-wide, and other tests run alongside)
        // by a later one, since it stays due until it is.
        let touched_by_use = || async {
            let before = last().await;
            for _ in 0..50 {
                use_blueprint_token(&pool, "t").await.unwrap().unwrap();
                touch_settles().await;
                if last().await != before {
                    return true;
                }
            }
            false
        };
        assert_eq!(last().await, None);
        assert!(touched_by_use().await, "the first use marks it");

        set("datetime('now', '-30 seconds')").await;
        let before = last().await;
        use_blueprint_token(&pool, "t").await.unwrap().unwrap();
        touch_settles().await;
        assert_eq!(last().await, before, "within the minute: not written");

        set("datetime('now', '-2 minutes')").await;
        assert!(touched_by_use().await, "after it: written");
    }

    /// A revoke that lands between a token's lookup and its touch is not
    /// followed by a "last used" after it.
    #[tokio::test]
    async fn test_a_revoked_token_is_never_touched() {
        let pool = test_pool().await;
        let id = bp_token(&pool, OWNER, "t", PlanReach::All).await.unwrap();
        assert!(revoke_blueprint_token(&pool, id, OWNER).await.unwrap());
        touch_blueprint_token(&pool, id).await;
        let last: Option<String> =
            sqlx::query_scalar("SELECT last_used_at FROM blueprint_tokens WHERE id = ?")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(last, None);
    }

    /// A database that cannot answer is an error, never the "no such row"
    /// that the routes would answer `401` or `404`.
    #[tokio::test]
    async fn test_a_database_error_is_not_read_as_a_missing_row() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        bp_token(&pool, OWNER, "t", PlanReach::All).await.unwrap();
        pool.close().await;

        assert!(use_blueprint_token(&pool, "t").await.is_err());
        assert!(try_get_blueprint_plan(&pool, p, id, OWNER).await.is_err());
        assert!(get_blueprint_revision_payload(&pool, p, id, OWNER, 1)
            .await
            .is_err());
        assert!(
            list_blueprint_projects_reached(&pool, OWNER, PlanReach::All)
                .await
                .is_err()
        );
        assert!(list_blueprint_plans_reached(&pool, OWNER, PlanReach::All)
            .await
            .is_err());
        assert!(
            list_blueprint_plans_by_name(&pool, OWNER, "site", PlanReach::All)
                .await
                .is_err()
        );
        assert!(
            get_blueprint_plan_by_name(&pool, OWNER, "site", "flow", PlanReach::All)
                .await
                .is_err()
        );
        assert!(revoke_blueprint_token(&pool, 1, OWNER).await.is_err());
        assert_eq!(
            save_blueprint_plan(
                &pool,
                p,
                id,
                OWNER,
                blueprint_doc::EMPTY_PLAN,
                1,
                &BlueprintAuthor::Browser
            )
            .await,
            BlueprintSaveOutcome::Failed
        );
    }

    /// A save that fails part-way is `Failed`, and leaves the plan as it was.
    #[tokio::test]
    async fn test_a_save_the_database_refuses_is_failed_not_missing() {
        let pool = test_pool().await;
        let p = bp_project(&pool, "site", OWNER).await;
        let id = bp_plan(&pool, p, "flow", OWNER).await;
        sqlx::query(
            "CREATE TRIGGER no_revisions BEFORE INSERT ON blueprint_revisions
             BEGIN SELECT RAISE(ABORT, 'refused for the test'); END",
        )
        .execute(&pool)
        .await
        .unwrap();
        let saved = save_blueprint_plan(
            &pool,
            p,
            id,
            OWNER,
            blueprint_doc::EMPTY_PLAN,
            1,
            &BlueprintAuthor::Token {
                id: 1,
                label: "t".into(),
            },
        )
        .await;
        assert_eq!(saved, BlueprintSaveOutcome::Failed);
        assert_eq!(
            get_blueprint_plan(&pool, p, id, OWNER).await.unwrap().rev,
            1
        );
    }

    /// The project list an AI token sees: every project for a token for every
    /// plan, only its plan's project for a token for one, none once that
    /// plan is gone.
    #[tokio::test]
    async fn test_projects_reached_follow_the_tokens_reach() {
        let pool = test_pool().await;
        let site = bp_project(&pool, "site", OWNER).await;
        bp_project(&pool, "empty", OWNER).await;
        let other = bp_project(&pool, "other", OWNER).await;
        let flow = bp_plan(&pool, site, "flow", OWNER).await;
        bp_plan(&pool, other, "x", OWNER).await;
        let alex = UserId(create_user(&pool, "alex", "hash").await.unwrap());
        bp_project(&pool, "alexs", alex).await;

        assert_eq!(
            list_blueprint_projects_reached(&pool, OWNER, PlanReach::All)
                .await
                .unwrap(),
            ["empty", "other", "site"]
        );
        assert_eq!(
            list_blueprint_projects_reached(&pool, OWNER, PlanReach::Only(flow))
                .await
                .unwrap(),
            ["site"]
        );
        assert!(
            list_blueprint_projects_reached(&pool, alex, PlanReach::Only(flow))
                .await
                .unwrap()
                .is_empty(),
            "another user's plan reaches nothing"
        );
        assert!(delete_blueprint_plan(&pool, site, flow, OWNER).await);
        assert!(
            list_blueprint_projects_reached(&pool, OWNER, PlanReach::Only(flow))
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// Why the read-then-write functions open with `BEGIN IMMEDIATE`. A
    /// deferred transaction that has read holds a shared lock; when another
    /// connection is committing (it holds the write lock and waits for that
    /// shared lock to clear), the first one's write cannot wait without a
    /// deadlock, so SQLite fails it at once, busy timeout or not. Opened with
    /// `begin_immediate`, the same read-then-write takes the write lock
    /// first and both land.
    #[tokio::test]
    async fn test_a_read_then_write_survives_a_concurrent_writer_only_when_immediate() {
        use sqlx::Connection;
        let (pool, path) = file_pool("immediate").await;
        let url = format!("sqlite:{}", path.display());
        let other_writer = |url: String| {
            tokio::spawn(async move {
                let mut b = sqlx::SqliteConnection::connect(&url).await.unwrap();
                sqlx::query("BEGIN IMMEDIATE").execute(&mut b).await?;
                sqlx::query("UPDATE users SET name = name")
                    .execute(&mut b)
                    .await?;
                sqlx::query("COMMIT").execute(&mut b).await.map(|_| ())
            })
        };

        // Deferred: read, let the other writer reach its commit, then write.
        let mut a = pool.begin().await.unwrap();
        sqlx::query("SELECT COUNT(*) FROM users")
            .fetch_one(&mut *a)
            .await
            .unwrap();
        let b = other_writer(url.clone());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let write = sqlx::query("UPDATE users SET name = name")
            .execute(&mut *a)
            .await;
        assert!(write.is_err(), "the control: deferred fails at once");
        drop(a);
        b.await.unwrap().unwrap();

        // Immediate: the same, and both land.
        let mut a = begin_immediate(&pool).await.unwrap();
        sqlx::query("SELECT COUNT(*) FROM users")
            .fetch_one(&mut *a)
            .await
            .unwrap();
        let b = other_writer(url.clone());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        sqlx::query("UPDATE users SET name = name")
            .execute(&mut *a)
            .await
            .unwrap();
        a.commit().await.unwrap();
        b.await.unwrap().unwrap();

        pool.close().await;
        let _ = std::fs::remove_file(&path);
    }

    /// The six functions that read and then write in one transaction open it
    /// with `begin_immediate`.
    #[test]
    fn test_the_read_then_write_transactions_begin_immediate() {
        let src = include_str!("db.rs");
        for f in [
            "set_post_tags",
            "delete_post_and_get_urls",
            "take_challenge",
            "delete_food_item",
            "create_recipe_from_slot",
            "delete_task_image",
        ] {
            let at = src.find(&format!("pub async fn {f}(")).expect(f);
            let body = &src[at..at + src[at..].find("\n}\n").unwrap()];
            assert!(body.contains("begin_immediate(pool)"), "{f}");
            assert!(!body.contains("pool.begin()"), "{f}");
        }
    }

    /// One token touch at a time: a second cannot start while the first is
    /// out, and can once it is done. Tests share the process-wide flag, so
    /// this asks only what its own guard implies.
    #[test]
    fn test_only_one_touch_is_out_at_a_time() {
        // Another test's touch may be out; wait it out.
        let first = loop {
            if let Some(g) = TouchGuard::try_start() {
                break g;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(
            TouchGuard::try_start().is_none(),
            "a second while one is out"
        );
        drop(first);
        let again = loop {
            if let Some(g) = TouchGuard::try_start() {
                break g;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        drop(again);
    }
}
