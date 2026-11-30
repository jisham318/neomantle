//! Assets API (upload, metadata, content, archive), asset permissions, and the experience icon
//! and thumbnails with their cookie fallbacks.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::auth::{OperationAuth, ScopeTarget};
use crate::client::{ApiResponse, Begun, FileContent, Part, RequestSpec, RobloxClient};
use crate::error::{parse_status_value, ApiError, ApiResult};
use crate::ops;
use crate::serde_util;
use crate::universes::Creator;

/// Asset types the Assets API can upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AssetType {
    /// Image (use this, not `Decal`, when the id goes into texture properties).
    Image,
    /// Decal (also creates a separate image asset).
    Decal,
    /// Audio.
    Audio,
    /// Model (uploaded as a package; content can be updated).
    Model,
    /// Mesh.
    Mesh,
    /// Animation.
    Animation,
    /// Video.
    Video,
}

impl AssetType {
    /// The `assetType` string.
    pub const fn as_str(&self) -> &'static str {
        match self {
            AssetType::Image => "Image",
            AssetType::Decal => "Decal",
            AssetType::Audio => "Audio",
            AssetType::Model => "Model",
            AssetType::Mesh => "Mesh",
            AssetType::Animation => "Animation",
            AssetType::Video => "Video",
        }
    }
}

/// `creationContext.assetPrivacy`. Icons and thumbnails must be `OpenUse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AssetPrivacy {
    /// The asset type's default.
    Default,
    /// Usable by everyone.
    OpenUse,
    /// Restricted to the creator and explicit grants.
    Restricted,
}

impl AssetPrivacy {
    /// The `assetPrivacy` string.
    pub const fn as_str(&self) -> &'static str {
        match self {
            AssetPrivacy::Default => "Default",
            AssetPrivacy::OpenUse => "OpenUse",
            AssetPrivacy::Restricted => "Restricted",
        }
    }
}

/// The `fileContent` media type the Assets API expects for a file extension (without the dot,
/// any case), per the upload table in the Assets usage guide.
pub fn asset_media_type(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "bmp" => "image/bmp",
        "tga" => "image/tga",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "fbx" => "model/fbx",
        "gltf" => "model/gltf+json",
        "glb" => "model/gltf-binary",
        "rbxm" | "rbxmx" => "model/x-rbxm",
        "mesh" => "model/x-file-mesh-data",
        "mp4" => "video/mp4",
        "mov" => "video/mov",
        _ => return None,
    })
}

/// Media type of an image sent to the game-pass, developer-product, badge and legacy
/// icon/thumbnail endpoints; unknown extensions are sent as `application/octet-stream`.
pub(crate) fn image_media_type(file: &FileContent) -> &'static str {
    file.extension()
        .as_deref()
        .and_then(asset_media_type)
        .filter(|t| t.starts_with("image/"))
        .unwrap_or("application/octet-stream")
}

fn upload_media_type(file: &FileContent, asset_type: AssetType) -> ApiResult<&'static str> {
    if asset_type == AssetType::Mesh {
        return Ok("model/x-file-mesh-data");
    }
    file.extension()
        .as_deref()
        .and_then(asset_media_type)
        .ok_or_else(|| {
            ApiError::InvalidInput(format!(
                "{}: unsupported file type for an asset upload (supported: png, jpg, jpeg, bmp, \
                 tga, mp3, ogg, wav, flac, fbx, gltf, glb, rbxm, rbxmx, mp4, mov)",
                file.file_name
            ))
        })
}

/// What to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAssetRequest {
    /// Asset type.
    pub asset_type: AssetType,
    /// Display name.
    pub display_name: String,
    /// Description (≤ 1000 characters).
    pub description: String,
    /// Owner of the new asset.
    pub creator: Creator,
    /// Privacy override; `Some(AssetPrivacy::OpenUse)` for icons and thumbnails.
    pub asset_privacy: Option<AssetPrivacy>,
    /// Upload fee the caller accepts, in Robux. When the real fee is higher the upload fails
    /// with 400 instead of spending more.
    pub expected_price: Option<u64>,
}

impl CreateAssetRequest {
    /// A request with no privacy override and no expected price.
    pub fn new(
        asset_type: AssetType,
        display_name: impl Into<String>,
        description: impl Into<String>,
        creator: Creator,
    ) -> Self {
        CreateAssetRequest {
            asset_type,
            display_name: display_name.into(),
            description: description.into(),
            creator,
            asset_privacy: None,
            expected_price: None,
        }
    }

    fn to_request_json(&self) -> Value {
        let creator = match self.creator {
            Creator::User(id) => json!({ "userId": id.to_string() }),
            Creator::Group(id) => json!({ "groupId": id.to_string() }),
        };
        let mut context = Map::new();
        context.insert("creator".to_owned(), creator);
        if let Some(privacy) = self.asset_privacy {
            context.insert("assetPrivacy".to_owned(), json!(privacy.as_str()));
        }
        if let Some(price) = self.expected_price {
            context.insert("expectedPrice".to_owned(), json!(price));
        }
        json!({
            "assetType": self.asset_type.as_str(),
            "displayName": self.display_name,
            "description": self.description,
            "creationContext": Value::Object(context),
        })
    }
}

/// One entry of an asset's `previews` list (a place's detail-page thumbnails).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AssetPreview {
    /// `assets/{id}`.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub asset: String,
    /// Alternative text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
}

impl AssetPreview {
    /// A preview pointing at an image asset id.
    pub fn new(asset_id: u64, alt_text: Option<String>) -> Self {
        AssetPreview {
            asset: asset_path(asset_id),
            alt_text: alt_text.filter(|t| !t.is_empty()),
        }
    }

    /// The image asset id parsed from `asset`.
    pub fn asset_id(&self) -> Option<u64> {
        serde_util::trailing_id(&self.asset)
    }
}

/// `assets/{id}`, the form the Assets API uses to reference an asset.
pub fn asset_path(asset_id: u64) -> String {
    format!("assets/{asset_id}")
}

/// Moderation state of an asset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModerationResult {
    /// `Reviewing` | `Rejected` | `Approved`.
    pub moderation_state: Option<String>,
}

/// An asset as returned by the Assets API. Updates may return only the changed fields, so
/// everything is optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Asset {
    /// `assets/{id}`.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub path: String,
    /// Asset id (a string on the wire).
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub asset_id: Option<u64>,
    /// Revision (version) id, a decimal string.
    pub revision_id: Option<String>,
    /// RFC 3339 time of the revision.
    pub revision_create_time: Option<String>,
    /// Display name.
    pub display_name: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// Asset type name.
    pub asset_type: Option<String>,
    /// `{ "creator": { "userId" | "groupId": "…" } }`.
    pub creation_context: Option<Value>,
    /// Moderation result.
    pub moderation_result: Option<ModerationResult>,
    /// `Active` | `Archived`.
    pub state: Option<String>,
    /// Whether the latest revision is published (places).
    pub is_published: Option<bool>,
    /// Icon asset path (`assets/{id}`), for places.
    pub icon: Option<String>,
    /// Thumbnails, for places.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub previews: Vec<AssetPreview>,
}

impl Asset {
    /// The asset id, from `assetId` or `path`.
    pub fn id(&self) -> Option<u64> {
        self.asset_id
            .or_else(|| serde_util::trailing_id(&self.path))
    }

    /// The icon's image asset id.
    pub fn icon_asset_id(&self) -> Option<u64> {
        self.icon.as_deref().and_then(serde_util::trailing_id)
    }

    /// The revision number.
    pub fn revision(&self) -> Option<u64> {
        self.revision_id
            .as_deref()
            .and_then(|r| r.trim().parse().ok())
    }
}

/// A metadata update of an asset; only fields that are set are named in `updateMask`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetMetadataUpdate {
    /// New display name.
    pub display_name: Option<String>,
    /// New description.
    pub description: Option<String>,
    /// New icon as `assets/{id}`; `Some("")` removes it. Places only.
    pub icon: Option<String>,
    /// The complete, ordered thumbnail list (replaces the existing one). Places only.
    pub previews: Option<Vec<AssetPreview>>,
}

impl AssetMetadataUpdate {
    /// The `updateMask` field names.
    pub fn field_mask(&self) -> Vec<&'static str> {
        let mut mask = Vec::new();
        if self.display_name.is_some() {
            mask.push("displayName");
        }
        if self.description.is_some() {
            mask.push("description");
        }
        if self.icon.is_some() {
            mask.push("icon");
        }
        if self.previews.is_some() {
            mask.push("previews");
        }
        mask
    }

    fn to_request_json(&self, asset_id: u64) -> Value {
        let mut body = Map::new();
        body.insert("assetId".to_owned(), json!(asset_id.to_string()));
        if let Some(v) = &self.display_name {
            body.insert("displayName".to_owned(), json!(v));
        }
        if let Some(v) = &self.description {
            body.insert("description".to_owned(), json!(v));
        }
        if let Some(v) = &self.icon {
            body.insert("icon".to_owned(), json!(v));
        }
        if let Some(v) = &self.previews {
            body.insert("previews".to_owned(), json!(v));
        }
        Value::Object(body)
    }
}

/// `AssetsUploadApi.Operation`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct AssetOperation {
    path: Option<String>,
    operation_id: Option<String>,
    #[serde(deserialize_with = "serde_util::null_as_default")]
    done: bool,
    error: Option<Value>,
    response: Option<Value>,
}

impl AssetOperation {
    /// The id to poll: `operationId`, or the rest of a `path` of the form `operations/{id}`.
    /// Nothing else is an operation id; in particular not the last segment of `assets/{id}`.
    fn id(&self) -> Option<String> {
        let usable = |id: &&str| !id.is_empty() && !id.contains(['/', '?', '#']);
        self.operation_id
            .as_deref()
            .map(str::trim)
            .filter(usable)
            .or_else(|| {
                self.path
                    .as_deref()
                    .and_then(|path| path.trim().strip_prefix("operations/"))
                    .filter(usable)
            })
            .map(str::to_owned)
    }
}

/// What a 2xx answer of the Assets API holds: a long-running operation, or the asset itself (a
/// metadata `PATCH` "returns the Operation ID for checking the update status / returns the
/// updated metadata fields").
enum AssetAnswer {
    Operation(AssetOperation),
    Asset(Asset),
}

/// Fields only an `Operation` has.
const OPERATION_FIELDS: [&str; 4] = ["operationId", "done", "response", "error"];

/// Fields only an asset has.
const ASSET_FIELDS: [&str; 12] = [
    "assetId",
    "assetType",
    "displayName",
    "description",
    "revisionId",
    "revisionCreateTime",
    "creationContext",
    "moderationResult",
    "state",
    "isPublished",
    "icon",
    "previews",
];

fn asset_answer(response: &ApiResponse) -> ApiResult<AssetAnswer> {
    if response.body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(AssetAnswer::Operation(AssetOperation::default()));
    }
    let value: Value = response.json()?;
    let path = value.get("path").and_then(Value::as_str).unwrap_or("");
    let has = |name: &&str| value.get(*name).is_some_and(|v| !v.is_null());
    let is_asset = path.starts_with("assets/")
        || (!path.starts_with("operations/")
            && !OPERATION_FIELDS.iter().any(has)
            && ASSET_FIELDS.iter().any(has));
    let decode = |e: serde_json::Error| response.decode_error(e.to_string());
    if is_asset {
        serde_json::from_value(value)
            .map(AssetAnswer::Asset)
            .map_err(decode)
    } else {
        serde_json::from_value(value)
            .map(AssetAnswer::Operation)
            .map_err(decode)
    }
}

/// One media item of `GET games.roblox.com/v1/games/{u}/media`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExperienceMedia {
    /// Media id: the id the legacy thumbnail order / delete endpoints take.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub id: Option<u64>,
    /// Asset type name (`Image`, `YouTubeVideo`, …).
    pub asset_type: Option<String>,
    /// Image asset id. Documented as a separate field from `id`; never use it as a thumbnail
    /// id.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub image_id: Option<u64>,
    /// Whether moderation approved it.
    pub approved: Option<bool>,
    /// Alternative text.
    pub alt_text: Option<String>,
}

impl ExperienceMedia {
    /// The id the legacy thumbnail order / delete endpoints take: `id`, as in Mantle. Never
    /// `imageId`, which need not be in the same id space.
    pub fn thumbnail_id(&self) -> Option<u64> {
        self.id
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MediaList {
    #[serde(deserialize_with = "serde_util::null_as_default")]
    data: Vec<ExperienceMedia>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct UploadImageResponse {
    #[serde(deserialize_with = "serde_util::opt_u64")]
    target_id: Option<u64>,
}

fn target_id(response: &ApiResponse) -> ApiResult<u64> {
    let parsed: UploadImageResponse = response.json()?;
    parsed.target_id.ok_or_else(|| ApiError::Decode {
        method: response.method.clone(),
        url: response.url.clone(),
        message: "the response has no targetId".to_owned(),
    })
}

/// One failed grant of [`RobloxClient::grant_asset_permissions`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GrantPermissionError {
    /// The asset the grant failed for.
    #[serde(deserialize_with = "serde_util::opt_u64")]
    pub asset_id: Option<u64>,
    /// Error code (name or number, as text).
    pub code: Option<Value>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct GrantPermissionsResponse {
    #[serde(deserialize_with = "serde_util::null_as_default")]
    errors: Vec<GrantPermissionError>,
}

/// The upload request for an icon or thumbnail image: an Open Use image owned by `owner`.
fn open_use_image_request(owner: Creator, display_name: &str) -> CreateAssetRequest {
    let mut request = CreateAssetRequest::new(AssetType::Image, display_name, "", owner);
    request.asset_privacy = Some(AssetPrivacy::OpenUse);
    // Image uploads are free; pin that so a deploy can never be charged for one by surprise.
    request.expected_price = Some(0);
    request
}

fn join_ids(ids: &[u64]) -> String {
    if ids.is_empty() {
        return "none".to_owned();
    }
    ids.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

impl RobloxClient {
    fn asset_url(&self, asset_id: u64) -> String {
        format!("{}/assets/v1/assets/{asset_id}", self.hosts().apis)
    }

    /// Waits for an Assets API operation and decodes its `response` as an [`Asset`]. An answer
    /// that already is the asset (see [`AssetAnswer`]) is returned as it is, without polling.
    async fn finish_asset_operation(
        &self,
        op: &OperationAuth,
        what: &str,
        first: ApiResponse,
    ) -> ApiResult<Asset> {
        let mut operation = match asset_answer(&first)? {
            AssetAnswer::Asset(asset) => return Ok(asset),
            AssetAnswer::Operation(operation) => operation,
        };
        if !operation.done {
            let id = operation
                .id()
                .ok_or_else(|| first.decode_error("the operation has no id to poll".to_owned()))?;
            let url = format!("{}/assets/v1/operations/{id}", self.hosts().apis);
            operation = self
                .poll(what, || async {
                    let current: AssetOperation = self
                        .execute(op, |_| RequestSpec::get(url.clone()))
                        .await?
                        .json()?;
                    Ok(current.done.then_some(current))
                })
                .await?;
        }
        if let Some(error) = operation.error.filter(|e| !e.is_null()) {
            let parsed = parse_status_value(&error);
            return Err(ApiError::OperationFailed {
                operation: what.to_owned(),
                message: parsed.message,
                code: parsed.code,
            });
        }
        match operation.response {
            Some(value) if !value.is_null() => {
                serde_json::from_value(value).map_err(|e| ApiError::Decode {
                    method: first.method.clone(),
                    url: first.url.clone(),
                    message: format!("the finished operation's response is not an asset: {e}"),
                })
            }
            _ => Ok(Asset::default()),
        }
    }

    /// The upload request of [`RobloxClient::create_asset`].
    fn create_asset_spec(
        &self,
        request: &CreateAssetRequest,
        file: &FileContent,
    ) -> ApiResult<RequestSpec> {
        let media_type = upload_media_type(file, request.asset_type)?;
        Ok(
            RequestSpec::post(format!("{}/assets/v1/assets", self.hosts().apis))
                .multipart(vec![
                    Part::json("request", request.to_request_json()),
                    Part::file("fileContent", file, media_type),
                ])
                .non_idempotent(),
        )
    }

    /// Waits for the upload operation started by the request of [`Self::create_asset_spec`].
    async fn finish_create_asset(
        &self,
        op: &OperationAuth,
        file: &FileContent,
        first: ApiResponse,
    ) -> ApiResult<(u64, Asset)> {
        let what = format!("the upload of {}", file.file_name);
        let asset = self.finish_asset_operation(op, &what, first).await?;
        match asset.id() {
            Some(id) => Ok((id, asset)),
            None => Err(ApiError::OperationFailed {
                operation: what,
                message: "the upload finished without returning an asset id".to_owned(),
                code: None,
            }),
        }
    }

    /// Uploads a new asset and waits for the upload operation to finish.
    ///
    /// The media type of the `fileContent` part follows the file extension (see
    /// [`asset_media_type`]). Never retried after the request was sent, except on 429.
    ///
    /// `POST {apis}/assets/v1/assets` (multipart: `request` JSON + `fileContent`), then
    /// `GET {apis}/assets/v1/operations/{operationId}` until done — scopes `asset:read` and
    /// `asset:write` for the creator.
    pub async fn create_asset(
        &self,
        request: &CreateAssetRequest,
        file: &FileContent,
    ) -> ApiResult<Asset> {
        let op = ops::create_asset(request.creator.scope_target());
        let spec = self.create_asset_spec(request, file)?;
        let first = self.execute(&op, |_| spec.clone()).await?;
        let (_, asset) = self.finish_create_asset(&op, file, first).await?;
        Ok(asset)
    }

    /// Reads an asset. `read_mask` selects metadata fields (`icon`, `previews`, `description`,
    /// `displayName`, …); empty = Roblox's default set. `owner` is the asset's creator, used
    /// for the scope check (pass `ScopeTarget::Any` when unknown).
    ///
    /// `GET {apis}/assets/v1/assets/{assetId}?readMask=…` — scope `asset:read`.
    pub async fn get_asset(
        &self,
        asset_id: u64,
        read_mask: &[&str],
        owner: ScopeTarget,
    ) -> ApiResult<Asset> {
        let url = self.asset_url(asset_id);
        let mask = read_mask.join(",");
        self.execute(&ops::get_asset(owner), |_| {
            RequestSpec::get(url.clone()).query_opt("readMask", (!mask.is_empty()).then_some(&mask))
        })
        .await?
        .json()
    }

    /// The request of [`RobloxClient::update_asset_metadata`].
    fn update_asset_metadata_spec(
        &self,
        asset_id: u64,
        update: &AssetMetadataUpdate,
    ) -> ApiResult<RequestSpec> {
        let mask = update.field_mask().join(",");
        if mask.is_empty() {
            return Err(ApiError::InvalidInput(
                "the asset metadata update names no field".to_owned(),
            ));
        }
        Ok(RequestSpec::patch(self.asset_url(asset_id))
            .query("updateMask", &mask)
            .multipart(vec![Part::json(
                "request",
                update.to_request_json(asset_id),
            )]))
    }

    /// Updates an asset's metadata (name, description, and for places the icon and the
    /// thumbnail list). Returns the fields Roblox reports back, which may be only the changed
    /// ones. Roblox answers either with an operation, which is polled, or with the updated
    /// asset itself.
    ///
    /// `PATCH {apis}/assets/v1/assets/{assetId}?updateMask=…` (multipart: `request` JSON) —
    /// scopes `asset:read` and `asset:write`.
    pub async fn update_asset_metadata(
        &self,
        asset_id: u64,
        update: &AssetMetadataUpdate,
        owner: ScopeTarget,
    ) -> ApiResult<Asset> {
        let op = ops::update_asset(owner);
        let spec = self.update_asset_metadata_spec(asset_id, update)?;
        let first = self.execute(&op, |_| spec.clone()).await?;
        self.finish_asset_operation(&op, &format!("the update of asset {asset_id}"), first)
            .await
    }

    /// Uploads new content for an asset, creating a new version. Supported for models. Never
    /// repeated after the request was sent (that would create a second version), except on
    /// 429.
    ///
    /// `PATCH {apis}/assets/v1/assets/{assetId}` (multipart: `request` JSON + `fileContent`),
    /// then operation polling — scopes `asset:read` and `asset:write`.
    pub async fn update_asset_content(
        &self,
        asset_id: u64,
        file: &FileContent,
        owner: ScopeTarget,
    ) -> ApiResult<Asset> {
        let media_type = upload_media_type(file, AssetType::Model)?;
        let op = ops::update_asset(owner);
        let url = self.asset_url(asset_id);
        let first = self
            .execute(&op, |_| {
                RequestSpec::patch(url.clone())
                    .multipart(vec![
                        Part::json("request", json!({ "assetId": asset_id.to_string() })),
                        Part::file("fileContent", file, media_type),
                    ])
                    .non_idempotent()
            })
            .await?;
        self.finish_asset_operation(
            &op,
            &format!("the content update of asset {asset_id}"),
            first,
        )
        .await
    }

    /// Archives an asset (it disappears from the site and stops working in experiences).
    ///
    /// `POST {apis}/assets/v1/assets/{assetId}:archive` — scope `asset:write`.
    pub async fn archive_asset(&self, asset_id: u64, owner: ScopeTarget) -> ApiResult<Asset> {
        let url = format!("{}:archive", self.asset_url(asset_id));
        self.execute(&ops::archive_asset(owner), |_| {
            RequestSpec::post(url.clone())
        })
        .await?
        .json_or_default()
    }

    /// Restores an archived asset.
    ///
    /// `POST {apis}/assets/v1/assets/{assetId}:restore` — scope `asset:write`.
    pub async fn restore_asset(&self, asset_id: u64, owner: ScopeTarget) -> ApiResult<Asset> {
        let url = format!("{}:restore", self.asset_url(asset_id));
        self.execute(&ops::archive_asset(owner), |_| {
            RequestSpec::post(url.clone())
        })
        .await?
        .json_or_default()
    }

    /// Grants an experience the "Use" permission on assets (needed for audio, which is private
    /// to its creator by default). Fails with `OperationFailed` if Roblox reports an error for
    /// any asset.
    ///
    /// `PATCH {apis}/asset-permissions-api/v1/assets/permissions` — scope
    /// `asset-permissions:write`, or the cookie on the same URL.
    pub async fn grant_asset_permissions(
        &self,
        universe_id: u64,
        asset_ids: &[u64],
    ) -> ApiResult<()> {
        if asset_ids.is_empty() {
            return Ok(());
        }
        let url = format!(
            "{}/asset-permissions-api/v1/assets/permissions",
            self.hosts().apis
        );
        let body = json!({
            "subjectType": "Universe",
            "subjectId": universe_id.to_string(),
            "action": "Use",
            "requests": asset_ids
                .iter()
                .map(|id| json!({ "assetId": id, "grantToDependencies": false }))
                .collect::<Vec<_>>(),
        });
        let response: GrantPermissionsResponse = self
            .execute(&ops::GRANT_ASSET_PERMISSIONS, |_| {
                RequestSpec::patch(url.clone()).json(body.clone())
            })
            .await?
            .json_or_default()?;
        if response.errors.is_empty() {
            return Ok(());
        }
        let details = response
            .errors
            .iter()
            .map(|e| {
                let code = match &e.code {
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => "unknown error".to_owned(),
                };
                match e.asset_id {
                    Some(id) => format!("asset {id}: {code}"),
                    None => code,
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        Err(ApiError::OperationFailed {
            operation: format!("granting experience {universe_id} permission to use assets"),
            message: details,
            code: None,
        })
    }

    // ------------------------------------------------------------ icon and thumbnails

    /// Sets a place's icon to an already uploaded Open Use image, or removes it (`None`).
    /// For the experience icon pass the start place.
    ///
    /// `PATCH {apis}/assets/v1/assets/{placeId}?updateMask=icon` — scopes `asset:read` and
    /// `asset:write`.
    pub async fn set_place_icon(
        &self,
        place_id: u64,
        image_asset_id: Option<u64>,
        owner: ScopeTarget,
    ) -> ApiResult<Asset> {
        let update = AssetMetadataUpdate {
            icon: Some(image_asset_id.map(asset_path).unwrap_or_default()),
            ..AssetMetadataUpdate::default()
        };
        self.update_asset_metadata(place_id, &update, owner).await
    }

    /// Replaces a place's ordered thumbnail list. Upload, reorder and delete are all this
    /// call: entries left out are removed.
    ///
    /// `PATCH {apis}/assets/v1/assets/{placeId}?updateMask=previews` — scopes `asset:read` and
    /// `asset:write`.
    pub async fn set_place_previews(
        &self,
        place_id: u64,
        previews: &[AssetPreview],
        owner: ScopeTarget,
    ) -> ApiResult<Asset> {
        let update = AssetMetadataUpdate {
            previews: Some(previews.to_vec()),
            ..AssetMetadataUpdate::default()
        };
        self.update_asset_metadata(place_id, &update, owner).await
    }

    /// Uploads `file` and makes it the experience icon; returns the icon's image asset id.
    ///
    /// API key: uploads an Open Use image (`POST {apis}/assets/v1/assets`) and sets it on the
    /// start place (`PATCH {apis}/assets/v1/assets/{startPlaceId}?updateMask=icon`) — scopes
    /// `asset:read` and `asset:write` for the owner.
    /// Cookie: `POST {publish}/v1/games/{universeId}/icon`.
    ///
    /// The route is chosen once. The cookie is used when the key cannot do it, or when Roblox
    /// refuses the key on the very first request (the upload). Once the image is uploaded, a
    /// failure of a later step is returned as it is: starting over with the cookie would
    /// upload the icon a second time.
    pub async fn set_experience_icon(
        &self,
        universe_id: u64,
        start_place_id: u64,
        owner: Creator,
        display_name: &str,
        file: &FileContent,
    ) -> ApiResult<u64> {
        let target = owner.scope_target();
        let request = open_use_image_request(owner, display_name);
        let begun = self
            .begin(&ops::experience_icon(target), || {
                self.create_asset_spec(&request, file)
            })
            .await?;
        match begun {
            Begun::Cookie => self.upload_experience_icon_legacy(universe_id, file).await,
            Begun::ApiKey(first) => {
                let asset_id = self.finish_image_upload(owner, file, first).await?;
                self.set_place_icon(start_place_id, Some(asset_id), target)
                    .await?;
                Ok(asset_id)
            }
        }
    }

    /// Uploads one thumbnail image and returns its id. Call
    /// [`RobloxClient::set_experience_thumbnails`] afterwards with the complete ordered list.
    ///
    /// API key: `POST {apis}/assets/v1/assets` (Open Use image) — scopes `asset:read` and
    /// `asset:write` for the owner. Returns the image asset id.
    /// Cookie: `POST {publish}/v1/games/{universeId}/thumbnail/image` (which also attaches the
    /// image to the experience). Returns the legacy thumbnail id (`targetId`).
    ///
    /// The cookie is only used instead of the key when the key cannot do it or is refused on
    /// the upload request itself, never after the upload was accepted.
    pub async fn upload_experience_thumbnail(
        &self,
        universe_id: u64,
        owner: Creator,
        display_name: &str,
        file: &FileContent,
    ) -> ApiResult<u64> {
        let request = open_use_image_request(owner, display_name);
        let begun = self
            .begin(&ops::experience_thumbnails(owner.scope_target()), || {
                self.create_asset_spec(&request, file)
            })
            .await?;
        match begun {
            Begun::Cookie => {
                self.upload_experience_thumbnail_legacy(universe_id, file)
                    .await
            }
            Begun::ApiKey(first) => self.finish_image_upload(owner, file, first).await,
        }
    }

    /// Makes `thumbnails` the experience's complete, ordered thumbnail list; images not listed
    /// are removed.
    ///
    /// API key: `PATCH {apis}/assets/v1/assets/{startPlaceId}?updateMask=previews` — scopes
    /// `asset:read` and `asset:write` for the owner.
    /// Cookie: reads `GET {games}/v1/games/{universeId}/media`, deletes the media whose `id`
    /// is not listed with `DELETE {develop}/v1/universes/{universeId}/thumbnails/{id}` and
    /// orders the rest with `POST {develop}/v1/universes/{universeId}/thumbnails/order` (alt
    /// text is not supported on this route). On this route the ids must be the ones the
    /// cookie route of [`RobloxClient::upload_experience_thumbnail`] returned: if none of them
    /// is among the experience's media, nothing is deleted and an error explains the mismatch.
    ///
    /// The route is chosen once: the cookie is used when the key cannot do it or is refused
    /// on the `PATCH` itself, before anything was changed.
    pub async fn set_experience_thumbnails(
        &self,
        universe_id: u64,
        start_place_id: u64,
        owner: Creator,
        thumbnails: &[AssetPreview],
    ) -> ApiResult<()> {
        let target = owner.scope_target();
        let update = AssetMetadataUpdate {
            previews: Some(thumbnails.to_vec()),
            ..AssetMetadataUpdate::default()
        };
        let begun = self
            .begin(&ops::experience_thumbnails(target), || {
                self.update_asset_metadata_spec(start_place_id, &update)
            })
            .await?;
        match begun {
            Begun::Cookie => {
                self.set_experience_thumbnails_legacy(universe_id, thumbnails)
                    .await
            }
            Begun::ApiKey(first) => {
                // Key only from here on, so polling can never wander off to the cookie route.
                let what = format!("the update of asset {start_place_id}");
                self.finish_asset_operation(&ops::update_asset(target), &what, first)
                    .await?;
                Ok(())
            }
        }
    }

    /// Finishes an Open Use image upload that was started on the API-key route and returns
    /// the image asset id. Polls with the key-only upload descriptor, so nothing after the
    /// accepted upload can fall back to the cookie route.
    async fn finish_image_upload(
        &self,
        owner: Creator,
        file: &FileContent,
        first: ApiResponse,
    ) -> ApiResult<u64> {
        let op = ops::create_asset(owner.scope_target());
        let (asset_id, _) = self.finish_create_asset(&op, file, first).await?;
        Ok(asset_id)
    }

    /// The cookie route of [`RobloxClient::set_experience_thumbnails`].
    async fn set_experience_thumbnails_legacy(
        &self,
        universe_id: u64,
        thumbnails: &[AssetPreview],
    ) -> ApiResult<()> {
        let wanted: Vec<u64> = thumbnails.iter().filter_map(|t| t.asset_id()).collect();
        if wanted.len() != thumbnails.len() {
            // Dropping an unreadable entry would get its thumbnail deleted below.
            return Err(ApiError::InvalidInput(
                "a thumbnail entry does not name an asset as assets/{id}".to_owned(),
            ));
        }
        let current: Vec<u64> = self
            .list_experience_media(universe_id)
            .await?
            .iter()
            .filter_map(ExperienceMedia::thumbnail_id)
            .collect();
        let unwanted: Vec<u64> = current
            .iter()
            .copied()
            .filter(|id| !wanted.contains(id))
            .collect();
        // Safety net: when thumbnails are wanted but not one of them is among the experience's
        // media, the ids are from another id space (image assets uploaded with an API key, a
        // stale state file, …). Deleting "everything else" would then delete every thumbnail.
        if !wanted.is_empty()
            && !unwanted.is_empty()
            && !wanted.iter().any(|id| current.contains(id))
        {
            return Err(ApiError::OperationFailed {
                operation: format!(
                    "setting the thumbnails of experience {universe_id} with the .ROBLOSECURITY \
                     cookie"
                ),
                message: format!(
                    "none of the requested thumbnail ids ({}) is among the experience's current \
                     media ids ({}), so nothing was deleted or reordered. The legacy thumbnail \
                     endpoints only know thumbnails uploaded through them; images uploaded with \
                     an API key are image assets and have to be set with an API key that has \
                     asset:read and asset:write",
                    join_ids(&wanted),
                    join_ids(&current)
                ),
                code: None,
            });
        }
        for id in unwanted {
            self.delete_experience_thumbnail_legacy(universe_id, id)
                .await?;
        }
        if !wanted.is_empty() {
            self.set_experience_thumbnail_order_legacy(universe_id, &wanted)
                .await?;
        }
        Ok(())
    }

    /// Lists the experience's media (thumbnails and videos).
    ///
    /// `GET {games}/v1/games/{universeId}/media` — public. This is the listing whose `id` the
    /// legacy thumbnail order / delete endpoints take (the v2 listing only has `imageId`).
    pub async fn list_experience_media(&self, universe_id: u64) -> ApiResult<Vec<ExperienceMedia>> {
        let url = format!("{}/v1/games/{universe_id}/media", self.hosts().games);
        let list: MediaList = self
            .execute(&ops::LIST_EXPERIENCE_MEDIA, |_| {
                RequestSpec::get(url.clone())
            })
            .await?
            .json_or_default()?;
        Ok(list.data)
    }

    /// Uploads the experience icon through the legacy API; returns the icon asset id. Never
    /// repeated after the request was sent, except on 429.
    ///
    /// `POST {publish}/v1/games/{universeId}/icon` (multipart part `request.files`) — cookie
    /// only.
    pub async fn upload_experience_icon_legacy(
        &self,
        universe_id: u64,
        file: &FileContent,
    ) -> ApiResult<u64> {
        let url = format!("{}/v1/games/{universe_id}/icon", self.hosts().publish);
        let response = self
            .execute(&ops::LEGACY_EXPERIENCE_ICON, |_| {
                RequestSpec::post(url.clone())
                    .multipart(vec![Part::file(
                        "request.files",
                        file,
                        image_media_type(file),
                    )])
                    .non_idempotent()
            })
            .await?;
        target_id(&response)
    }

    /// Removes the experience icon through the legacy API.
    ///
    /// `POST {www}/places/icons/remove-icon` (form `placeId`, `placeIconId`) — cookie only.
    pub async fn remove_experience_icon_legacy(
        &self,
        start_place_id: u64,
        icon_asset_id: u64,
    ) -> ApiResult<()> {
        let url = format!("{}/places/icons/remove-icon", self.hosts().www);
        self.execute(&ops::LEGACY_EXPERIENCE_ICON, |_| {
            RequestSpec::post(url.clone()).form(vec![
                ("placeId".to_owned(), start_place_id.to_string()),
                ("placeIconId".to_owned(), icon_asset_id.to_string()),
            ])
        })
        .await?;
        Ok(())
    }

    /// Uploads a thumbnail through the legacy API; returns its id. Never repeated after the
    /// request was sent (that would attach the image twice), except on 429.
    ///
    /// `POST {publish}/v1/games/{universeId}/thumbnail/image` (multipart part `request.files`)
    /// — cookie only.
    pub async fn upload_experience_thumbnail_legacy(
        &self,
        universe_id: u64,
        file: &FileContent,
    ) -> ApiResult<u64> {
        let url = format!(
            "{}/v1/games/{universe_id}/thumbnail/image",
            self.hosts().publish
        );
        let response = self
            .execute(&ops::LEGACY_EXPERIENCE_THUMBNAILS, |_| {
                RequestSpec::post(url.clone())
                    .multipart(vec![Part::file(
                        "request.files",
                        file,
                        image_media_type(file),
                    )])
                    .non_idempotent()
            })
            .await?;
        target_id(&response)
    }

    /// Sets the thumbnail order through the legacy API.
    ///
    /// `POST {develop}/v1/universes/{universeId}/thumbnails/order` (`{"thumbnailIds": […]}`) —
    /// cookie only.
    pub async fn set_experience_thumbnail_order_legacy(
        &self,
        universe_id: u64,
        thumbnail_ids: &[u64],
    ) -> ApiResult<()> {
        let url = format!(
            "{}/v1/universes/{universe_id}/thumbnails/order",
            self.hosts().develop
        );
        let body = json!({ "thumbnailIds": thumbnail_ids });
        self.execute(&ops::LEGACY_EXPERIENCE_THUMBNAILS, |_| {
            RequestSpec::post(url.clone()).json(body.clone())
        })
        .await?;
        Ok(())
    }

    /// Deletes one thumbnail through the legacy API.
    ///
    /// `DELETE {develop}/v1/universes/{universeId}/thumbnails/{thumbnailId}` — cookie only.
    pub async fn delete_experience_thumbnail_legacy(
        &self,
        universe_id: u64,
        thumbnail_id: u64,
    ) -> ApiResult<()> {
        let url = format!(
            "{}/v1/universes/{universe_id}/thumbnails/{thumbnail_id}",
            self.hosts().develop
        );
        self.execute(&ops::LEGACY_EXPERIENCE_THUMBNAILS, |_| {
            RequestSpec::delete(url.clone())
        })
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn media_types_follow_the_reference_table() {
        let cases = [
            ("png", "image/png"),
            ("JPEG", "image/jpeg"),
            ("jpg", "image/jpeg"),
            ("bmp", "image/bmp"),
            ("tga", "image/tga"),
            ("mp3", "audio/mpeg"),
            ("ogg", "audio/ogg"),
            ("wav", "audio/wav"),
            ("flac", "audio/flac"),
            ("fbx", "model/fbx"),
            ("gltf", "model/gltf+json"),
            ("glb", "model/gltf-binary"),
            ("rbxm", "model/x-rbxm"),
            ("rbxmx", "model/x-rbxm"),
            ("mp4", "video/mp4"),
            ("mov", "video/mov"),
        ];
        for (ext, expected) in cases {
            assert_eq!(asset_media_type(ext), Some(expected), "{ext}");
        }
        assert_eq!(asset_media_type("exe"), None);
        assert_eq!(
            image_media_type(&FileContent::new("a.PNG", vec![0u8])),
            "image/png"
        );
        assert_eq!(
            image_media_type(&FileContent::new("a.mp3", vec![0u8])),
            "application/octet-stream"
        );
    }

    #[test]
    fn create_request_json() {
        let mut request =
            CreateAssetRequest::new(AssetType::Image, "logo", "A logo", Creator::Group(7000001));
        request.asset_privacy = Some(AssetPrivacy::OpenUse);
        request.expected_price = Some(0);
        assert_eq!(
            request.to_request_json(),
            json!({
                "assetType": "Image",
                "displayName": "logo",
                "description": "A logo",
                "creationContext": {
                    "creator": {"groupId": "7000001"},
                    "assetPrivacy": "OpenUse",
                    "expectedPrice": 0
                }
            })
        );
        let request = CreateAssetRequest::new(AssetType::Audio, "s", "", Creator::User(7));
        assert_eq!(
            request.to_request_json()["creationContext"],
            json!({"creator": {"userId": "7"}})
        );
    }

    #[test]
    fn metadata_update_mask_and_json() {
        let update = AssetMetadataUpdate {
            icon: Some(asset_path(55)),
            previews: Some(vec![
                AssetPreview::new(1, Some("first".to_owned())),
                AssetPreview::new(2, None),
            ]),
            ..AssetMetadataUpdate::default()
        };
        assert_eq!(update.field_mask(), vec!["icon", "previews"]);
        assert_eq!(
            update.to_request_json(9),
            json!({
                "assetId": "9",
                "icon": "assets/55",
                "previews": [{"asset": "assets/1", "altText": "first"}, {"asset": "assets/2"}]
            })
        );
    }

    #[test]
    fn operation_ids_come_only_from_operations() {
        let operation = |json: &str| serde_json::from_str::<AssetOperation>(json).expect("json");
        assert_eq!(
            operation(r#"{"path":"operations/abc-1","done":false}"#).id(),
            Some("abc-1".to_owned())
        );
        assert_eq!(
            operation(r#"{"operationId":"op9","path":"assets/22"}"#).id(),
            Some("op9".to_owned())
        );
        assert_eq!(operation(r#"{"path":"assets/22"}"#).id(), None);
        assert_eq!(operation(r#"{"path":"operations/"}"#).id(), None);
        assert_eq!(operation(r#"{"path":"operations/a/b"}"#).id(), None);
        assert_eq!(operation(r#"{"operationId":"","path":"22"}"#).id(), None);
    }

    #[test]
    fn media_thumbnail_id_is_the_media_id() {
        let media: ExperienceMedia =
            serde_json::from_str(r#"{"id":41,"assetType":"Image","imageId":9001}"#).expect("json");
        assert_eq!(media.thumbnail_id(), Some(41));
        let v2: ExperienceMedia =
            serde_json::from_str(r#"{"assetType":"Image","imageId":9001}"#).expect("json");
        assert_eq!(v2.thumbnail_id(), None);
    }

    #[test]
    fn asset_parses_string_ids() {
        let a: Asset = serde_json::from_str(
            r#"{"path":"assets/2205400862","revisionId":"1","assetId":"2205400862",
                "displayName":"n","assetType":"Image","creationContext":{"creator":{"userId":"1"}},
                "moderationResult":{"moderationState":"Reviewing"},"state":"Active",
                "icon":"assets/5","previews":[{"asset":"assets/6","altText":"x"}]}"#,
        )
        .expect("asset");
        assert_eq!(a.id(), Some(2205400862));
        assert_eq!(a.revision(), Some(1));
        assert_eq!(a.icon_asset_id(), Some(5));
        assert_eq!(a.previews[0].asset_id(), Some(6));
        let partial: Asset =
            serde_json::from_str(r#"{"path":"assets/3","previews":null}"#).expect("partial asset");
        assert_eq!(partial.id(), Some(3));
    }
}
