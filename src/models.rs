use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Post {
    pub id: i64,
    pub caption: String,
    pub image_url: String,
    pub webp_url: String,
    pub avif_url: String,
    pub format: String,
    pub file_size_bytes: i64,
    pub created_at: String,
    /// Intrinsic pixel dimensions, from migration 012. `0` means unknown —
    /// either a pre-012 row or a header the `image` crate could not parse.
    /// `post_card.html` emits width/height only when both are non-zero, since
    /// `width="0"` would collapse the image.
    pub image_width: i64,
    pub image_height: i64,
    /// The raw `visibility` column text, from migration 013 — parse it with
    /// [`Visibility::from_row`] wherever behaviour depends on it.
    ///
    /// A `String` rather than the enum because six queries select the posts
    /// columns and each would otherwise need a sqlx type override. It is also
    /// `Serialize`, so it appears in the JSON API — harmless, since that route
    /// serves a visitor nothing but `public` rows.
    pub visibility: String,
}

/// One month's worth of the feed, computed in the handler.
///
/// Grouping lives in Rust rather than the template because a month is also a
/// layout unit: each group renders its own `columns` block, which is what makes
/// a full-bleed divider composable with a CSS multi-column masonry.
#[derive(Debug, Clone)]
pub struct MonthGroup {
    /// `YYYY-MM` — the first seven characters of the ISO8601 `created_at`.
    pub label: String,
    /// Posts in **this page's** slice of the month, not the month's total. A
    /// month straddling the page boundary leaves its divider reading `5` above
    /// 8 cards once Load more appends the rest, because the divider is not
    /// re-rendered. That is inherent to append-only pagination; a per-month
    /// COUNT is not in this slice's scope.
    pub count: usize,
    /// False when the previous page already rendered this month's divider. The
    /// label survives suppression, because the next page's `last_month`
    /// parameter is built from it.
    pub show_divider: bool,
    pub posts: Vec<Post>,
}

/// Extensibility hook: add new variants here as post formats are implemented.
#[derive(Debug, Clone, PartialEq)]
pub enum PostFormat {
    Single,
}

impl PostFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Single => "single",
        }
    }
}

impl Default for PostFormat {
    fn default() -> Self {
        Self::Single
    }
}

/// A post's visibility state.
///
/// `public` is listed everywhere; `unlisted` is excluded from the feed and the
/// JSON API but still served by its permalink; `hidden` is served to nobody but
/// an admin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Public,
    Unlisted,
    Hidden,
}

impl Visibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Unlisted => "unlisted",
            Self::Hidden => "hidden",
        }
    }

    /// Strict parse, for input arriving from outside — a PATCH body or a
    /// multipart field. `None` is a 400 at the call site, never a default:
    /// silently coercing a typo to some state would look like the request
    /// succeeded.
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "public" => Some(Self::Public),
            "unlisted" => Some(Self::Unlisted),
            "hidden" => Some(Self::Hidden),
            _ => None,
        }
    }

    /// Lenient parse, for a value read back out of the database — and it fails
    /// **closed**. A corrupt row, or one written by a future version that knows
    /// a state this build does not, must not render to the public.
    pub fn from_row(s: &str) -> Self {
        Self::from_str(s).unwrap_or(Self::Hidden)
    }
}

impl Default for Visibility {
    fn default() -> Self {
        Self::Public
    }
}

/// Who is asking.
///
/// Built once at the handler edge from `OptionalAdmin` and the `?visitor=1`
/// preview flag, then used for **both** the db call and the template flags.
/// Deriving those two separately is how a preview ends up rendering a visitor's
/// post set with admin badges and controls over it — getting wrong precisely the
/// thing the preview exists to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewer {
    Visitor,
    Admin,
}

impl Viewer {
    pub fn is_admin(&self) -> bool {
        matches!(self, Self::Admin)
    }
}

/// The page head's numbers.
///
/// `total` is viewer-dependent: an admin's total is every post, a visitor's is
/// the public count. The other three are rendered for an admin only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PostCounts {
    pub total: i64,
    pub public: i64,
    pub unlisted: i64,
    pub hidden: i64,
}

/// The feed's one filter, threaded through `get_posts_page` and `count_posts`.
///
/// `tags` arrive already normalized — `normalize_tags` is applied once, at the
/// form/query edge, same discipline as `set_post_tags`. `vis` is `None` for
/// every visitor call: only an admin may request a visibility subset, and
/// Task 4's query-string parser is what enforces that — this struct itself
/// places no restriction on the field. `q` is the raw, unescaped search term;
/// `like_pattern` is applied inside `db.rs`, never by the caller.
#[derive(Debug, Clone, Default)]
pub struct PostFilter {
    pub q: Option<String>,
    pub tags: Vec<String>,          // normalized; empty = no tag filter
    pub collection: Option<String>, // slug
    pub vis: Option<Vec<String>>,   // None = viewer default; Some = admin subset
}

/// A row of the `collections` table.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub created_at: String,
}

/// A collection joined with its post count.
///
/// `count` is viewer-aware: it is computed by Task 2's queries, scoped to
/// whatever posts the current viewer (admin vs. visitor) is allowed to see.
#[derive(Debug, Clone)]
pub struct CollectionWithCount {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub count: i64,
}

/// A tag name joined with its post count.
///
/// `count` is viewer-aware: it is computed by Task 2's queries, scoped to
/// whatever posts the current viewer (admin vs. visitor) is allowed to see.
#[derive(Debug, Clone)]
pub struct TagWithCount {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateCollectionError {
    InvalidName,
    DuplicateSlug(String), // payload: existing name
}

/// A live session joined to the user it belongs to.
///
/// The user's flags ride along because `get_session` joins `users` — the auth
/// extractors run on every request, including each HTMX fragment swap on the
/// fitness page, and a second round-trip per swap to answer "is this person an
/// admin?" would be paid on every interaction.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Session {
    pub id: String,
    pub expires_at: String,
    pub user_id: i64,
    pub user_name: String,
    pub is_owner: bool,
    pub is_admin: bool,
}

impl Session {
    /// The only admin question anything should ask.
    ///
    /// The owner is an admin without carrying the grant flag, so nothing reads
    /// `is_admin` directly — reading the raw column is how the owner ends up
    /// locked out of their own portfolio the first time someone revokes a grant.
    pub fn is_effective_admin(&self) -> bool {
        self.is_owner || self.is_admin
    }
}

/// A user as the management page lists them.
///
/// `has_pin` and `is_locked` are derived in SQL rather than exposing the hash
/// or the timestamp: the page needs to say "PIN set" and "locked", and nothing
/// that renders a template should be holding a credential.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRow {
    pub id: i64,
    pub name: String,
    pub is_owner: bool,
    pub is_admin: bool,
    pub has_pin: bool,
    pub is_locked: bool,
    pub created_at: String,
}

/// What the PIN login path needs, and nothing more.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserAuth {
    pub id: i64,
    /// Empty when the user has no PIN — `verify_pin` rejects that, so a
    /// passkey-only account cannot be reached by supplying an empty PIN.
    pub pin_hash: String,
    pub failed_pin_attempts: i64,
    pub is_locked: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PasskeyCredential {
    pub id: String,
    pub passkey_json: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuthChallengeState {
    pub id: String,
    pub state_json: String,
}

/// Whose nutrition data a query touches.
///
/// A newtype rather than a bare `i64`, for the same reason [`Viewer`] exists on
/// the post side: it makes the wrong call a *compile* error rather than a
/// silent read of someone else's food log. Two properties earn its keep —
///
/// 1. **It cannot be omitted.** Every nutrition `db.rs` function takes one, so
///    a query written without an owner does not compile.
/// 2. **It cannot be transposed.** These functions take several integers —
///    `insert_meal_entry` alone has a food id and a user id, `get_recent_foods`
///    has a user id and a limit. As bare `i64`s the compiler would happily
///    accept them in the wrong order and the bug would surface as one user's
///    entries appearing in another's day.
///
/// Accepting one is not the same as *using* it: for anything addressed by row
/// id, the id must appear in the `WHERE` clause beside the row's own id, or a
/// guessed sequential id still reaches another user's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserId(pub i64);

impl UserId {
    /// The raw id, for binding into a query.
    pub fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct FoodItem {
    pub id: i64,
    pub name: String,
    pub brand: String,
    pub barcode: Option<String>,
    pub calories: f64,
    pub protein: f64,
    pub carbs: f64,
    pub fat: f64,
    pub fiber: f64,
    pub sugar: f64,
    pub sodium: f64,
    pub saturated_fat: f64,
    pub package_size: Option<f64>,
    pub custom_portions: String,
    pub image_url: String,
    pub category: String,
    /// What the food's basis is called — "pack", "breast", "scoop". Shared,
    /// because it describes the food rather than the eater. Migration 022.
    pub base_name: String,
    pub is_favourite: i64,
    pub default_portion_g: Option<f64>,
    pub created_at: String,
}

/// A reference image that drawing tasks are attached to.
/// One image can have many tasks (different focus, style, modification, …).
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct TaskImage {
    pub id: i64,
    pub title: String,
    pub image_url: String,
    pub created_at: String,
}

/// A drawing task joined with its reference image — what the /tasks page lists.
/// `subject`, `difficulty` and `task_type` are the three filterable axes.
#[derive(Debug, Clone)]
pub struct DrawingTaskWithImage {
    pub id: i64,
    pub image_id: i64,
    pub title: String,
    pub prompt: String,
    pub subject: String,
    pub difficulty: String,
    pub task_type: String,
    pub completed: bool,
    pub created_at: String,
    pub image_title: String,
    pub image_url: String,
}

#[derive(Debug, Clone)]
pub struct RecipeWithTotals {
    pub id: i64,
    pub name: String,
    pub item_count: i64,
    pub total_cal: f64,
}

#[derive(Debug, Clone)]
pub struct RecentFood {
    pub food_item_id: i64,
    pub name: String,
    pub last_grams: f64,
    pub last_slot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct MealEntry {
    pub id: i64,
    pub food_item_id: i64,
    pub date: String,
    pub grams: f64,
    pub slot: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Targets {
    pub calories: f64,
    pub protein: f64,
    pub carbs: f64,
    pub fat: f64,
}

/// A food this user habitually eats at one slot — the "usual at breakfast"
/// card. Macros ride along per 100 g so the thumbnail can wear the same
/// dominance ring the logged row uses.
#[derive(Debug, Clone)]
pub struct UsualFood {
    pub food_item_id: i64,
    pub name: String,
    pub image_url: String,
    pub protein: f64,
    pub carbs: f64,
    pub fat: f64,
    pub last_grams: f64,
}

/// How many grams the food's basis is: the pack it comes in, else the amount
/// this user usually takes, else 100 g.
///
/// Lives here rather than beside either caller because both the row's fraction
/// buttons and the day query need the same answer, and a basis that disagreed
/// between them would label a button "½ pack" while logging half of something
/// else. A zero or negative package size is missing data, not a 0 g pack.
pub fn basis_grams(package_size: Option<f64>, usual: Option<f64>) -> f64 {
    package_size
        .filter(|g| *g > 0.0)
        .or(usual.filter(|g| *g > 0.0))
        .unwrap_or(100.0)
}

#[derive(Debug, Clone)]
pub struct MealEntryWithFood {
    pub entry_id: i64,
    pub food_item_id: i64,
    pub food_name: String,
    /// Rendered after the name as `Skyr natural · Arla`; empty for own-brand.
    pub brand: String,
    /// The row's thumbnail when the food has one. Empty falls back to the
    /// letter tile — a real state, not a placeholder, since most catalog rows
    /// are typed in rather than scanned.
    pub image_url: String,
    /// Grams the food is packaged or served in, and what to call that unit.
    /// The row's fraction buttons are computed from these.
    pub base_grams: f64,
    pub base_name: String,
    pub slot: String,
    pub grams: f64,
    pub calories: f64,
    pub protein: f64,
    pub carbs: f64,
    pub fat: f64,
    pub fiber: f64,
    pub sugar: f64,
    pub sodium: f64,
    pub saturated_fat: f64,
}

// ── Sorting sessions (crate sort → van load) ──────────────────────────────

/// One sorting session, whole. `payload` is the JSON document the plan was
/// generated as, stored verbatim and never interpreted by the database layer —
/// [`crate::routes::sorting`] owns its shape.
///
/// `total_steps` and `total_crates` are denormalised out of that payload at
/// insert time. They exist so the session list can draw a progress bar without
/// parsing every blob it lists; they are a cache of the payload, not a second
/// source of truth, and nothing but the insert writes them.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SortingSession {
    pub id: i64,
    pub route_name: String,
    pub session_date: String,
    pub total_steps: i64,
    pub total_crates: i64,
    pub payload: String,
    pub created_at: String,
}

/// A session as the index page lists it — everything except the payload, plus
/// the completed-step count. Deliberately payload-free: the list renders a
/// dozen of these and none of them needs the document.
#[derive(Debug, Clone)]
pub struct SortingSessionSummary {
    pub id: i64,
    pub route_name: String,
    pub session_date: String,
    pub total_crates: i64,
    /// Crates aboard after the last action — the live board's progress. Read
    /// off that one row rather than replayed, so it can be one action stale.
    pub crates_in: i64,
    /// How many actions the log holds. `0` is "not started"; the crate count
    /// alone cannot say that, because a route can be an action in and still
    /// have nothing in the van.
    pub actions: i64,
}

/// One entry in a session's action log, as the board replays it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SortingAction {
    pub seq: i64,
    pub kind: String,
    pub payload: String,
}

/// An action on its way in. Borrowed rather than owned because it is built from
/// a request body and used once.
#[derive(Debug, Clone, Copy)]
pub struct NewSortingAction<'a> {
    pub seq: i64,
    pub kind: &'a str,
    pub payload: &'a str,
    pub crates: i64,
    pub positions: i64,
}

// ── Blueprints ──────────────────────────────────────────────────────────────

/// One of the owner's Blueprints projects, with how many plans it holds.
#[derive(Debug, Clone)]
pub struct BlueprintProject {
    pub id: i64,
    pub name: String,
    pub plans: i64,
}

/// A plan as a list draws it: no payload.
#[derive(Debug, Clone)]
pub struct BlueprintPlanSummary {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub rev: i64,
    pub updated_at: String,
}

/// A plan, whole. `payload` is the document exactly as the browser sent it;
/// [`crate::blueprint_doc`] owns its shape. Its ids are the ones the caller
/// asked for, so they are not repeated here.
#[derive(Debug, Clone)]
pub struct BlueprintPlan {
    pub name: String,
    pub payload: String,
    pub rev: i64,
}

/// What a create or rename came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueprintNameOutcome {
    Done(i64),
    /// The parent already holds something of that name.
    Taken,
    /// No such row for this user (a project or plan id that is not theirs).
    Missing,
}

/// What a save came to. The save is one compare-and-set, so there is no
/// window between checking the rev and writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlueprintSaveOutcome {
    /// Stored as this new rev.
    Saved(i64),
    /// Someone saved first; this is the rev they left.
    Stale(i64),
    /// No such plan for this user.
    Missing,
    /// The database could not answer (busy past its timeout, or an I/O
    /// error). Nothing was written. Never read as `Missing`: the routes
    /// answer it `503`, "try again", not `404`, "the plan is gone".
    Failed,
}

/// Who wrote a revision of a plan. Every accepted save names one, and
/// `db::save_blueprint_plan` stores it on the revision row it writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlueprintAuthor {
    /// The editor in a signed-in tab. Consecutive browser saves within ten
    /// minutes of each other share one revision row.
    Browser,
    /// An AI's PUT. The label is copied onto the row beside the id, so the
    /// history reads the same after the token is revoked.
    Token { id: i64, label: String },
    /// "Revert to this" in the History tab: the payload of `of_rev`, put
    /// back as a new rev.
    Revert { of_rev: i64 },
}

impl BlueprintAuthor {
    /// The word the `author` column holds.
    pub fn kind(&self) -> &'static str {
        match self {
            BlueprintAuthor::Browser => "browser",
            BlueprintAuthor::Token { .. } => "token",
            BlueprintAuthor::Revert { .. } => "revert",
        }
    }

    /// What a row holds. The column's CHECK allows only the three words; a
    /// row whose detail is missing reads as the browser, which claims least.
    pub fn from_row(
        kind: &str,
        token_id: Option<i64>,
        token_label: Option<String>,
        reverted_rev: Option<i64>,
    ) -> Self {
        match (kind, token_id, token_label, reverted_rev) {
            ("token", Some(id), Some(label), _) => BlueprintAuthor::Token { id, label },
            ("revert", _, _, Some(of_rev)) => BlueprintAuthor::Revert { of_rev },
            _ => BlueprintAuthor::Browser,
        }
    }

    /// Whether an AI wrote it: the History tab marks those rows.
    pub fn is_token(&self) -> bool {
        matches!(self, BlueprintAuthor::Token { .. })
    }

    /// Who, as the History tab lists it: `browser`, the token's label, or
    /// `revert of rev 3`.
    pub fn label(&self) -> String {
        match self {
            BlueprintAuthor::Browser => "browser".into(),
            BlueprintAuthor::Token { label, .. } => label.clone(),
            BlueprintAuthor::Revert { of_rev } => format!("revert of rev {of_rev}"),
        }
    }

    /// Who, as the "changed elsewhere" banner finishes its sentence
    /// "Rev 5 was saved by …". This is the `by` of the `/rev` answer.
    pub fn by(&self) -> String {
        match self {
            BlueprintAuthor::Browser => "the editor in another tab".into(),
            BlueprintAuthor::Token { label, .. } => format!("the AI token {label}"),
            BlueprintAuthor::Revert { of_rev } => format!("a revert to rev {of_rev}"),
        }
    }
}

/// One row of a plan's history, without its payload.
#[derive(Debug, Clone)]
pub struct BlueprintRevision {
    /// The rev this revision reached. For a run of browser saves it is the
    /// run's latest.
    pub rev: i64,
    pub author: BlueprintAuthor,
    pub summary: crate::blueprint_doc::Summary,
    /// When the run began; equal to `updated_at` for a single write.
    pub created_at: String,
    pub updated_at: String,
}

/// What an AI token may do. `Write` also allows the PUT; both may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenScope {
    Read,
    Write,
}

impl TokenScope {
    pub fn as_str(self) -> &'static str {
        match self {
            TokenScope::Read => "read",
            TokenScope::Write => "write",
        }
    }

    /// What the mint form sent. Strict: anything but the two words is `None`,
    /// and the form is refused.
    pub fn from_form(s: &str) -> Option<Self> {
        match s {
            "read" => Some(TokenScope::Read),
            "write" => Some(TokenScope::Write),
            _ => None,
        }
    }

    /// What a row holds. The column's CHECK allows only the two words; if a
    /// row ever held anything else it reads as the lesser scope.
    pub fn from_row(s: &str) -> Self {
        match s {
            "write" => TokenScope::Write,
            _ => TokenScope::Read,
        }
    }
}

/// Which plans an AI token reaches: every plan of the owner, or exactly one.
///
/// Every `db.rs` function behind the AI routes takes one of these beside the
/// owner's [`UserId`] and puts it in its `WHERE`, so a plan outside a token's
/// reach behaves exactly like one that does not exist. A handler cannot
/// forget the check: there is no way to call those functions without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanReach {
    All,
    /// One `blueprint_plans.id`. If that plan was deleted the id matches
    /// nothing, ever again: plan ids are never reused.
    Only(i64),
}

impl PlanReach {
    pub fn from_row(plan_id: Option<i64>) -> Self {
        match plan_id {
            None => PlanReach::All,
            Some(id) => PlanReach::Only(id),
        }
    }

    /// The plan id to bind into a query: `NULL` for every plan.
    pub fn only(self) -> Option<i64> {
        match self {
            PlanReach::All => None,
            PlanReach::Only(id) => Some(id),
        }
    }
}

/// A live token as its lookup returns it: who minted it and what it may do.
/// Never the token or its hash.
#[derive(Debug, Clone)]
pub struct BlueprintTokenAuth {
    pub id: i64,
    pub user_id: i64,
    pub label: String,
    pub scope: TokenScope,
    pub reach: PlanReach,
}

/// A token as the panel lists it. Never the token or its hash: only the
/// prefix is kept in readable form.
#[derive(Debug, Clone)]
pub struct BlueprintTokenRow {
    pub id: i64,
    pub label: String,
    pub prefix: String,
    pub scope: TokenScope,
    /// `None`: every plan. `Some`: scoped to one plan.
    pub plan_id: Option<i64>,
    /// "project / plan" of the plan it is scoped to. `None` when the token
    /// reaches every plan, and also when its one plan has been deleted.
    pub plan_name: Option<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
}

/// A plan the AI asked for by name, with the ids a save will need.
#[derive(Debug, Clone)]
pub struct BlueprintNamedPlan {
    pub project_id: i64,
    pub plan_id: i64,
    pub name: String,
    pub payload: String,
    pub rev: i64,
}

/// One line of the AI's index: a plan a token reaches, by its names.
#[derive(Debug, Clone)]
pub struct BlueprintReachedPlan {
    pub project: String,
    pub name: String,
    pub rev: i64,
}
