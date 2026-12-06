//! The endpoints of the fake Roblox: one arm per method and path.

use base64::Engine;
use neomantle_config::sha256_hex;
use serde_json::{json, Map, Value};

use super::{
    Access, Alias, Asset, Auth, Badge, Notification, Owner, PlaceVersion, Recorded, Reply, Secret,
    Sellable, Universe, World, BADGE_PRICE, SECRETS_KEY_ID, TIME,
};

type Outcome = Result<Reply, Reply>;

/// The universe's X25519 secret key for secrets. Fixed, so that runs are repeatable.
fn secrets_key() -> crypto_box::SecretKey {
    crypto_box::SecretKey::from_bytes([42u8; 32])
}

fn id(segment: &str) -> Result<u64, Reply> {
    segment
        .parse()
        .map_err(|_| Reply::errors(400, 0, "The id is not a number."))
}

fn not_found(what: &str) -> Reply {
    Reply::cloud(404, "NOT_FOUND", &format!("{what} not found."))
}

fn bad_request(message: &str) -> Reply {
    Reply::cloud(400, "INVALID_ARGUMENT", message)
}

/// The JSON object of a request body. A body has to say what it is.
fn json_body(request: &Recorded) -> Result<Map<String, Value>, Reply> {
    if !request
        .content_type
        .as_deref()
        .is_some_and(|content_type| content_type.starts_with("application/json"))
    {
        return Err(Reply::errors(415, 0, "UnsupportedMediaType"));
    }
    match serde_json::from_slice(&request.body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(bad_request("The request body is not a JSON object.")),
    }
}

/// A `POST` without a body still has to send `Content-Length: 0`.
fn no_body(request: &Recorded) -> Result<(), Reply> {
    if !request.body.is_empty() {
        return Err(bad_request("This endpoint takes no body."));
    }
    if request.content_length.as_deref() != Some("0") {
        return Err(Reply::errors(411, 0, "Length Required"));
    }
    Ok(())
}

/// The JSON of the `request` part of an Assets API call, which has to be sent as JSON.
fn asset_request(request: &Recorded) -> Result<Value, Reply> {
    let part = request
        .part("request")
        .ok_or_else(|| bad_request("The request part is required."))?;
    if part.content_type.as_deref() != Some("application/json") {
        return Err(bad_request("The request part must be application/json."));
    }
    serde_json::from_slice(&part.bytes).map_err(|_| bad_request("The request part is not JSON."))
}

fn parse_bool(text: &str) -> Result<bool, Reply> {
    match text.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(bad_request("A boolean field is neither true nor false.")),
    }
}

/// The field names of an `updateMask` query; without one, every field of the body.
fn update_mask(request: &Recorded, body: &Map<String, Value>) -> Vec<String> {
    match request.query("updateMask") {
        Some(mask) => mask
            .split(',')
            .map(|field| field.trim().to_owned())
            .filter(|field| !field.is_empty())
            .collect(),
        None => body.keys().cloned().collect(),
    }
}

const SOCIAL_LINK_FIELDS: [&str; 7] = [
    "facebookSocialLink",
    "twitterSocialLink",
    "youtubeSocialLink",
    "twitchSocialLink",
    "discordSocialLink",
    "robloxGroupSocialLink",
    "guildedSocialLink",
];

impl World {
    fn universe_mut(&mut self, universe_id: u64) -> Result<&mut Universe, Reply> {
        self.universes
            .get_mut(&universe_id)
            .ok_or_else(|| not_found("Universe"))
    }

    fn require_universe(&self, universe_id: u64) -> Result<&Universe, Reply> {
        self.universes
            .get(&universe_id)
            .ok_or_else(|| not_found("Universe"))
    }

    /// A place, as long as it belongs to this experience.
    fn place_in(&mut self, universe_id: u64, place_id: u64) -> Result<&mut super::Place, Reply> {
        self.places
            .get_mut(&place_id)
            .filter(|place| place.universe_id == Some(universe_id))
            .ok_or_else(|| not_found("Place"))
    }

    /// `Universe` of Open Cloud v2. Like Open Cloud, it leaves out what is false or unset.
    fn universe_json(&self, universe: &Universe) -> Value {
        let root = self.places.get(&universe.root_place_id);
        let mut body = Map::new();
        body.insert("path".into(), json!(format!("universes/{}", universe.id)));
        body.insert("createTime".into(), json!(TIME));
        body.insert("updateTime".into(), json!(TIME));
        body.insert(
            "displayName".into(),
            json!(root.map(|place| place.name.clone()).unwrap_or_default()),
        );
        body.insert(
            "description".into(),
            json!(root
                .map(|place| place.description.clone())
                .unwrap_or_default()),
        );
        match universe.owner {
            Owner::User(id) => body.insert("user".into(), json!(format!("users/{id}"))),
            Owner::Group(id) => body.insert("group".into(), json!(format!("groups/{id}"))),
        };
        body.insert(
            "visibility".into(),
            json!(if universe.active { "PUBLIC" } else { "PRIVATE" }),
        );
        body.insert("ageRating".into(), json!("AGE_RATING_UNSPECIFIED"));
        for (name, value) in [
            ("desktopEnabled", universe.desktop),
            ("mobileEnabled", universe.mobile),
            ("tabletEnabled", universe.tablet),
            ("consoleEnabled", universe.console),
            ("vrEnabled", universe.vr),
            ("voiceChatEnabled", universe.voice_chat),
        ] {
            if value {
                body.insert(name.into(), json!(true));
            }
        }
        if let Some(price) = universe.private_server_price {
            body.insert("privateServerPriceRobux".into(), json!(price));
        }
        for (field, link) in &universe.social_links {
            body.insert(field.clone(), link.clone());
        }
        body.insert(
            "rootPlace".into(),
            json!(format!(
                "universes/{}/places/{}",
                universe.id, universe.root_place_id
            )),
        );
        Value::Object(body)
    }

    fn place_json(&self, place: &super::Place) -> Value {
        let universe_id = place.universe_id.unwrap_or_default();
        let root = self
            .universes
            .get(&universe_id)
            .is_some_and(|universe| universe.root_place_id == place.id);
        json!({
            "path": format!("universes/{universe_id}/places/{}", place.id),
            "createTime": TIME,
            "updateTime": TIME,
            "displayName": place.name,
            "description": place.description,
            "serverSize": place.server_size,
            "root": root,
            "universeRuntimeCreation": false,
        })
    }

    fn legacy_place_json(&self, place: &super::Place) -> Value {
        let root = place
            .universe_id
            .and_then(|id| self.universes.get(&id))
            .is_some_and(|universe| universe.root_place_id == place.id);
        json!({
            "id": place.id,
            "universeId": place.universe_id,
            "name": place.name,
            "description": place.description,
            "maxPlayerCount": place.server_size,
            "socialSlotType": place.social_slot_type,
            "customSocialSlotsCount": place.custom_social_slots_count,
            "allowCopying": place.allow_copying,
            "currentSavedVersion": place.current_version(),
            "isRootPlace": root,
            "isAllGenresAllowed": true,
            "allowedGearTypes": [],
            "maxPlayersAllowed": 700,
            "created": TIME,
            "updated": TIME,
        })
    }

    /// The legacy configuration: Roblox's defaults with what was written on top.
    fn legacy_configuration_json(&self, universe: &Universe) -> Value {
        let root = self.places.get(&universe.root_place_id);
        let scales = |value: &str| {
            json!({
                "height": value, "width": value, "head": value, "depth": value,
                "proportion": value, "bodyType": value,
            })
        };
        let mut body = json!({
            "id": universe.id,
            "name": root.map(|place| place.name.clone()).unwrap_or_default(),
            "description": root.map(|place| place.description.clone()).unwrap_or_default(),
            "genre": "All",
            "universeAvatarType": "MorphToR15",
            "universeAnimationType": "PlayerChoice",
            "universeCollisionType": "OuterBox",
            "universeJointPositioningType": "ArtistIntent",
            "universeAvatarMinScales": scales("0.9"),
            "universeAvatarMaxScales": scales("1"),
            "universeAvatarAssetOverrides": [],
            "isForSale": false,
            "price": 0,
            "studioAccessToApisAllowed": false,
            "permissions": {
                "IsThirdPartyTeleportAllowed": false,
                "IsThirdPartyAssetAllowed": false,
                "IsThirdPartyPurchaseAllowed": false,
            },
            "isFriendsOnly": universe.friends_only,
            "isArchived": false,
        });
        if let Some(map) = body.as_object_mut() {
            for (key, value) in &universe.legacy {
                map.insert(key.clone(), value.clone());
            }
        }
        body
    }

    fn develop_universe_json(&self, universe: &Universe) -> Value {
        let root = self.places.get(&universe.root_place_id);
        let (creator_type, creator_id) = match universe.owner {
            Owner::User(id) => ("User", id),
            Owner::Group(id) => ("Group", id),
        };
        json!({
            "id": universe.id,
            "name": root.map(|place| place.name.clone()).unwrap_or_default(),
            "description": root.map(|place| place.description.clone()).unwrap_or_default(),
            "isArchived": false,
            "rootPlaceId": universe.root_place_id,
            "isActive": universe.active,
            // An inactive experience does not tell whether it is friends-only.
            "privacyType": match (universe.active, universe.friends_only) {
                (false, _) => "Private",
                (true, true) => "FriendsOnly",
                (true, false) => "Public",
            },
            "creatorType": creator_type,
            "creatorTargetId": creator_id,
            "creatorName": self.user_name,
            "created": TIME,
            "updated": TIME,
            "audiences": [],
        })
    }

    fn pass_json(pass: &Sellable) -> Value {
        json!({
            "gamePassId": pass.id,
            "name": pass.name,
            "description": pass.description,
            "isForSale": pass.for_sale,
            "iconAssetId": pass.icon_asset_id.unwrap_or(0),
            "createdTimestamp": TIME,
            "updatedTimestamp": TIME,
            "priceInformation": {
                "defaultPriceInRobux": pass.price,
                "enabledFeatures": if pass.managed_pricing { vec!["RegionalPricing"] } else { Vec::new() },
            },
            "isManagedPricingEnabled": pass.managed_pricing,
            "isTrialEnabled": false,
        })
    }

    fn product_json(product: &Sellable) -> Value {
        json!({
            "productId": product.id,
            "name": product.name,
            "description": product.description,
            "iconImageAssetId": product.icon_asset_id,
            "universeId": product.universe_id,
            "isForSale": product.for_sale,
            "priceInformation": {
                "defaultPriceInRobux": product.price,
                "enabledFeatures": if product.managed_pricing { vec!["RegionalPricing"] } else { Vec::new() },
            },
            "isImmutable": false,
            "createdTimestamp": TIME,
            "updatedTimestamp": TIME,
            "isManagedPricingEnabled": product.managed_pricing,
        })
    }

    fn badge_json(&self, badge: &Badge) -> Value {
        let root_place_id = self
            .universes
            .get(&badge.universe_id)
            .map(|universe| universe.root_place_id);
        json!({
            "id": badge.id,
            "name": badge.name,
            "description": badge.description,
            "displayName": badge.name,
            "displayDescription": badge.description,
            "enabled": badge.enabled,
            "iconImageId": badge.icon_image_id,
            "displayIconImageId": badge.icon_image_id,
            "created": TIME,
            "updated": TIME,
            "statistics": {"pastDayAwardedCount": 0, "awardedCount": 0, "winRatePercentage": 0.0},
            "awardingUniverse": {
                "id": badge.universe_id, "name": "Experience", "rootPlaceId": root_place_id,
            },
        })
    }

    /// Applies the multipart parts of a game pass or developer product write. Returns the
    /// changed item; nothing is stored yet.
    fn write_sellable(
        &mut self,
        request: &Recorded,
        mut item: Sellable,
    ) -> Result<Sellable, Reply> {
        if let Some(name) = request.text("name") {
            if name.is_empty() {
                return Err(bad_request("The name is empty."));
            }
            item.name = name;
        }
        if let Some(description) = request.text("description") {
            item.description = description;
        }
        if let Some(price) = request.text("price") {
            item.price = Some(
                price
                    .parse()
                    .map_err(|_| bad_request("The price is not a number."))?,
            );
        }
        if let Some(for_sale) = request.text("isForSale") {
            item.for_sale = parse_bool(&for_sale)?;
        }
        if let Some(managed_pricing) = request.text("isManagedPricingEnabled") {
            item.managed_pricing = parse_bool(&managed_pricing)?;
        }
        if item.for_sale && item.price.is_none() {
            return Err(bad_request("An item on sale needs a price."));
        }
        if let Some(icon) = request.part("imageFile") {
            if !icon
                .content_type
                .as_deref()
                .is_some_and(|content_type| content_type.starts_with("image/"))
            {
                return Err(bad_request("The image file is not an image."));
            }
            item.icon_asset_id = Some(self.next_id());
            item.icon_sha256 = Some(sha256_hex(&icon.bytes));
        }
        Ok(item)
    }

    /// Stores a new image the way an upload endpoint does and returns its id.
    fn store_image(&mut self, part: &super::Part, owner: Owner) -> u64 {
        let asset_id = self.next_id();
        self.assets.insert(
            asset_id,
            Asset {
                id: asset_id,
                asset_type: "Image".to_owned(),
                display_name: part.file_name.clone().unwrap_or_default(),
                owner,
                privacy: None,
                expected_price: None,
                content_type: part.content_type.clone().unwrap_or_default(),
                sha256: sha256_hex(&part.bytes),
            },
        );
        asset_id
    }

    /// An asset reference of the form `assets/{id}` that names an Open Use image.
    fn open_use_image(&self, reference: &str) -> Result<(), Reply> {
        let asset = reference
            .strip_prefix("assets/")
            .and_then(|id| id.parse::<u64>().ok())
            .and_then(|id| self.assets.get(&id))
            .ok_or_else(|| bad_request(&format!("{reference} is not an asset.")))?;
        if asset.asset_type != "Image" || asset.privacy.as_deref() != Some("OpenUse") {
            return Err(bad_request(&format!(
                "{reference} must be an Open Use image."
            )));
        }
        Ok(())
    }
}

/// Answers one request from the world.
pub(crate) fn route(world: &mut World, request: &Recorded) -> Outcome {
    let segments = request.segments();
    let method = request.method.as_str();
    match (method, segments.as_slice()) {
        // ------------------------------------------------------------ key introspection
        ("POST", ["apis", "api-keys", "v1", "introspect"]) => {
            world.admit(request, Access::Public)?;
            // The key goes in the body; sending it as a header as well is not what the
            // documented call does.
            if request.auth != Auth::None {
                return Err(bad_request("Introspection takes no credential header."));
            }
            let body = json_body(request)?;
            let key = world
                .api_key
                .as_ref()
                .filter(|key| body.get("apiKey").and_then(Value::as_str) == Some(&key.value))
                .ok_or_else(|| Reply::errors(401, 0, "Invalid API Key"))?;
            // Split form: `universe:write` is name `universe`, operation `write`.
            let mut scopes: Vec<(String, Vec<String>)> = Vec::new();
            for scope in &key.scopes {
                let (name, operation) = scope.split_once(':').unwrap_or((scope.as_str(), ""));
                match scopes.iter_mut().find(|(known, _)| known == name) {
                    Some((_, operations)) => operations.push(operation.to_owned()),
                    None => scopes.push((name.to_owned(), vec![operation.to_owned()])),
                }
            }
            Ok(Reply::ok(json!({
                "name": key.name,
                "authorizedUserId": world.user_id,
                "scopes": scopes
                    .into_iter()
                    .map(|(name, operations)| json!({"name": name, "operations": operations}))
                    .collect::<Vec<_>>(),
                "enabled": true,
                "expired": false,
                "expirationTimeUtc": "2027-01-01T12:00:00.000Z",
            })))
        }
        ("GET", ["users", "v1", "users", "authenticated"]) => {
            world.admit(request, Access::Cookie)?;
            Ok(Reply::ok(json!({
                "id": world.user_id, "name": world.user_name, "displayName": world.user_name,
            })))
        }

        // ------------------------------------------------------------ universes (Open Cloud)
        ("GET", ["apis", "cloud", "v2", "universes", universe]) => {
            world.admit(request, Access::Key(&[]))?;
            let universe = world.require_universe(id(universe)?)?;
            Ok(Reply::ok(world.universe_json(universe)))
        }
        ("PATCH", ["apis", "cloud", "v2", "universes", universe]) => {
            world.admit(request, Access::Key(&["universe:write"]))?;
            let universe_id = id(universe)?;
            let body = json_body(request)?;
            let mask = update_mask(request, &body);
            let universe = world.universe_mut(universe_id)?;
            for field in &mask {
                let value = body.get(field).filter(|value| !value.is_null());
                let flag = |value: Option<&Value>| match value {
                    Some(Value::Bool(flag)) => Ok(*flag),
                    None => Ok(false),
                    Some(_) => Err(bad_request(&format!("{field} must be a boolean."))),
                };
                match field.as_str() {
                    "desktopEnabled" => universe.desktop = flag(value)?,
                    "mobileEnabled" => universe.mobile = flag(value)?,
                    "tabletEnabled" => universe.tablet = flag(value)?,
                    "consoleEnabled" => universe.console = flag(value)?,
                    "vrEnabled" => universe.vr = flag(value)?,
                    "voiceChatEnabled" => universe.voice_chat = flag(value)?,
                    "privateServerPriceRobux" => {
                        universe.private_server_price = match value {
                            None => None,
                            Some(price) => Some(price.as_i64().ok_or_else(|| {
                                bad_request("privateServerPriceRobux must be an integer.")
                            })?),
                        }
                    }
                    link if SOCIAL_LINK_FIELDS.contains(&link) => match value {
                        Some(link) => {
                            if !link.get("uri").is_some_and(Value::is_string) {
                                return Err(bad_request("A social link needs a uri."));
                            }
                            universe.social_links.insert(field.clone(), link.clone());
                        }
                        // Named in the mask without a value: removed.
                        None => {
                            universe.social_links.remove(field);
                        }
                    },
                    other => {
                        return Err(bad_request(&format!(
                            "{other} is not a field that can be updated."
                        )))
                    }
                }
            }
            let universe = world.require_universe(universe_id)?;
            Ok(Reply::ok(world.universe_json(universe)))
        }
        ("POST", ["apis", "cloud", "v2", "universes", action])
            if action.ends_with(":restartServers") =>
        {
            world.admit(request, Access::Key(&["universe:write"]))?;
            let universe_id = id(action.trim_end_matches(":restartServers"))?;
            let body = Value::Object(json_body(request)?);
            world.universe_mut(universe_id)?.restarts.push(body);
            Ok(Reply::ok(json!({})))
        }
        ("POST", ["apis", "legacy-develop", "v1", "universes", universe, verb])
            if matches!(*verb, "activate" | "deactivate") =>
        {
            world.admit(request, Access::Key(&["legacy-universe:manage"]))?;
            no_body(request)?;
            set_active(world, id(universe)?, *verb == "activate")
        }
        ("POST", ["develop", "v1", "universes", universe, verb])
            if matches!(*verb, "activate" | "deactivate") =>
        {
            world.admit(request, Access::Cookie)?;
            no_body(request)?;
            set_active(world, id(universe)?, *verb == "activate")
        }

        // ------------------------------------------------------------ universes (legacy)
        ("GET", ["develop", "v1", "universes", universe]) => {
            world.admit(request, Access::Public)?;
            let universe = world.require_universe(id(universe)?)?;
            Ok(Reply::ok(world.develop_universe_json(universe)))
        }
        ("GET", ["develop", "v1", "universes", universe, "places"]) => {
            world.admit(request, Access::Public)?;
            let universe_id = id(universe)?;
            world.require_universe(universe_id)?;
            let data: Vec<Value> = world
                .places_of(universe_id)
                .iter()
                .map(|place| {
                    json!({
                        "id": place.id, "universeId": universe_id, "name": place.name,
                        "description": place.description,
                    })
                })
                .collect();
            Ok(Reply::ok(json!({
                "previousPageCursor": null, "nextPageCursor": null, "data": data,
            })))
        }
        ("GET", ["develop", "v1", "universes", universe, "configuration"]) => {
            world.admit(request, Access::Cookie)?;
            let universe = world.require_universe(id(universe)?)?;
            Ok(Reply::ok(world.legacy_configuration_json(universe)))
        }
        ("PATCH", ["develop", "v2", "universes", universe, "configuration"]) => {
            world.admit(request, Access::Cookie)?;
            let universe_id = id(universe)?;
            let body = json_body(request)?;
            let universe = world.universe_mut(universe_id)?;
            for (key, value) in body {
                if key == "isFriendsOnly" {
                    universe.friends_only = value
                        .as_bool()
                        .ok_or_else(|| bad_request("isFriendsOnly must be a boolean."))?;
                } else {
                    universe.legacy.insert(key, value);
                }
            }
            let universe = world.require_universe(universe_id)?;
            Ok(Reply::ok(world.legacy_configuration_json(universe)))
        }
        ("POST", ["apis", "universes", "v1", "universes", "create"]) => {
            world.admit(request, Access::Cookie)?;
            let body = json_body(request)?;
            if !body.get("templatePlaceId").is_some_and(Value::is_u64) {
                return Err(bad_request("templatePlaceId is required."));
            }
            let owner = match request.query("groupId") {
                Some(group_id) => Owner::Group(id(group_id)?),
                None => Owner::User(world.user_id),
            };
            let name = format!("{}'s Place", world.user_name);
            let (universe_id, root_place_id) = world.add_universe(owner, &name, "");
            Ok(Reply::ok(
                json!({"universeId": universe_id, "rootPlaceId": root_place_id}),
            ))
        }

        // ------------------------------------------------------------ places
        ("GET", ["apis", "cloud", "v2", "universes", universe, "places", place]) => {
            world.admit(request, Access::Key(&[]))?;
            let place = world.place_in(id(universe)?, id(place)?)?.clone();
            Ok(Reply::ok(world.place_json(&place)))
        }
        ("PATCH", ["apis", "cloud", "v2", "universes", universe, "places", place]) => {
            world.admit(request, Access::Key(&["universe.place:write"]))?;
            let body = json_body(request)?;
            let mask = update_mask(request, &body);
            let place = world.place_in(id(universe)?, id(place)?)?;
            for field in &mask {
                let value = body.get(field);
                let text = || {
                    value
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .ok_or_else(|| bad_request(&format!("{field} must be a string.")))
                };
                match field.as_str() {
                    "displayName" => place.name = text()?,
                    "description" => place.description = text()?,
                    "serverSize" => {
                        place.server_size = value
                            .and_then(Value::as_u64)
                            .and_then(|size| u32::try_from(size).ok())
                            .ok_or_else(|| bad_request("serverSize must be an integer."))?
                    }
                    other => {
                        return Err(bad_request(&format!(
                            "{other} is not a field that can be updated."
                        )))
                    }
                }
            }
            let place = place.clone();
            Ok(Reply::ok(world.place_json(&place)))
        }
        ("POST", ["apis", "universes", "v1", universe, "places", place, "versions"]) => {
            world.admit(request, Access::Key(&["universe-places:write"]))?;
            let content_type = request.content_type.clone().unwrap_or_default();
            if !matches!(
                content_type.as_str(),
                "application/octet-stream" | "application/xml"
            ) {
                return Err(bad_request("Invalid request / Invalid file content."));
            }
            let version_type = match request.query("versionType") {
                Some(version_type @ ("Saved" | "Published")) => version_type.to_owned(),
                _ => return Err(bad_request("Invalid versionType.")),
            };
            if request.body.is_empty() {
                return Err(bad_request("Invalid request / Invalid file content."));
            }
            let place = world.place_in(id(universe)?, id(place)?)?;
            let number = place.current_version() + 1;
            place.versions.push(PlaceVersion {
                number,
                version_type,
                content_type,
                sha256: sha256_hex(&request.body),
            });
            Ok(Reply::ok(json!({"versionNumber": number})))
        }
        ("POST", ["apis", "universes", "v1", "user", "universes", universe, "places"]) => {
            world.admit(request, Access::Cookie)?;
            let universe_id = id(universe)?;
            world.require_universe(universe_id)?;
            let body = json_body(request)?;
            if !body.get("templatePlaceId").is_some_and(Value::is_u64) {
                return Err(bad_request("templatePlaceId is required."));
            }
            let name = format!("{}'s Place", world.user_name);
            let place_id = world.add_place(universe_id, &name, "");
            Ok(Reply::ok(json!({"placeId": place_id})))
        }
        (
            "POST",
            ["apis", "universes", "v1", "universes", universe, "places", place, "remove-place"],
        ) => {
            world.admit(request, Access::Cookie)?;
            no_body(request)?;
            let (universe_id, place_id) = (id(universe)?, id(place)?);
            if world.require_universe(universe_id)?.root_place_id == place_id {
                return Err(Reply::errors(400, 0, "The root place cannot be removed."));
            }
            world.place_in(universe_id, place_id)?.universe_id = None;
            Ok(Reply::empty(200))
        }
        ("GET", ["develop", "v2", "places", place]) => {
            world.admit(request, Access::Cookie)?;
            let place = world
                .places
                .get(&id(place)?)
                .ok_or_else(|| not_found("Place"))?;
            Ok(Reply::ok(world.legacy_place_json(place)))
        }
        ("PATCH", ["develop", "v2", "places", place]) => {
            world.admit(request, Access::Cookie)?;
            let body = json_body(request)?;
            let place = world
                .places
                .get_mut(&id(place)?)
                .ok_or_else(|| not_found("Place"))?;
            for (key, value) in &body {
                match key.as_str() {
                    "allowCopying" => {
                        place.allow_copying = value
                            .as_bool()
                            .ok_or_else(|| bad_request("allowCopying must be a boolean."))?
                    }
                    "socialSlotType" => match value.as_str() {
                        Some(kind @ ("Automatic" | "Empty" | "Custom")) => {
                            place.social_slot_type = kind.to_owned();
                        }
                        _ => return Err(bad_request("socialSlotType is not valid.")),
                    },
                    "customSocialSlotsCount" => {
                        place.custom_social_slots_count =
                            value.as_u64().and_then(|count| u32::try_from(count).ok());
                    }
                    other => {
                        return Err(bad_request(&format!(
                            "the fake does not expect {other} in a legacy place update."
                        )))
                    }
                }
            }
            let place = place.clone();
            Ok(Reply::ok(world.legacy_place_json(&place)))
        }

        // ------------------------------------------------------------ assets
        ("POST", ["apis", "assets", "v1", "assets"]) => {
            world.admit(request, Access::Key(&["asset:read", "asset:write"]))?;
            let meta = asset_request(request)?;
            let file = request
                .part("fileContent")
                .ok_or_else(|| bad_request("fileContent is required."))?;
            let text = |name: &str| meta.get(name).and_then(Value::as_str).map(str::to_owned);
            let (Some(asset_type), Some(display_name), Some(_description)) =
                (text("assetType"), text("displayName"), text("description"))
            else {
                return Err(bad_request(
                    "assetType, displayName and description are required.",
                ));
            };
            let context = &meta["creationContext"];
            let creator = &context["creator"];
            let owner = match (
                creator.get("userId").and_then(Value::as_str),
                creator.get("groupId").and_then(Value::as_str),
            ) {
                (Some(user), None) => Owner::User(id(user)?),
                (None, Some(group)) => Owner::Group(id(group)?),
                _ => {
                    return Err(bad_request(
                        "creationContext.creator needs exactly one of userId and groupId, as \
                         strings.",
                    ))
                }
            };
            let content_type = file.content_type.clone().unwrap_or_default();
            let fits = match asset_type.as_str() {
                "Image" | "Decal" => content_type.starts_with("image/"),
                "Audio" => content_type.starts_with("audio/"),
                "Model" => content_type.starts_with("model/"),
                "Video" => content_type.starts_with("video/"),
                _ => false,
            };
            if !fits {
                return Err(bad_request(&format!(
                    "a {asset_type} cannot be uploaded as {content_type}."
                )));
            }
            let asset_id = world.next_id();
            let asset = Asset {
                id: asset_id,
                asset_type: asset_type.clone(),
                display_name: display_name.clone(),
                owner,
                privacy: context
                    .get("assetPrivacy")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                expected_price: context.get("expectedPrice").and_then(Value::as_u64),
                content_type,
                sha256: sha256_hex(&file.bytes),
            };
            world.assets.insert(asset_id, asset);
            let operation_id = format!("operation-{asset_id}");
            world.operations.insert(
                operation_id.clone(),
                // Still running at the first poll, done at the second.
                (
                    1,
                    json!({
                        "path": format!("assets/{asset_id}"),
                        "revisionId": "1",
                        "revisionCreateTime": TIME,
                        // A string, as on Roblox.
                        "assetId": asset_id.to_string(),
                        "displayName": display_name,
                        "description": "",
                        "assetType": asset_type,
                        "creationContext": {"creator": creator},
                        "moderationResult": {"moderationState": "Reviewing"},
                        "state": "Active",
                    }),
                ),
            );
            // Uploads are long-running: the answer only names the operation.
            Ok(Reply::ok(json!({
                "path": format!("operations/{operation_id}"),
                "operationId": operation_id,
                "done": false,
            })))
        }
        ("GET", ["apis", "assets", "v1", "operations", operation]) => {
            world.admit(request, Access::Key(&["asset:read"]))?;
            let (polls_left, response) = world
                .operations
                .get_mut(*operation)
                .ok_or_else(|| not_found("Operation"))?;
            if *polls_left > 0 {
                *polls_left -= 1;
                return Ok(Reply::ok(json!({
                    "path": format!("operations/{operation}"),
                    "operationId": operation,
                    "done": false,
                })));
            }
            Ok(Reply::ok(json!({
                "path": format!("operations/{operation}"),
                "operationId": operation,
                "done": true,
                "response": response,
            })))
        }
        // The icon and the thumbnails are metadata of the place's asset.
        ("PATCH", ["apis", "assets", "v1", "assets", place]) => {
            world.admit(request, Access::Key(&["asset:read", "asset:write"]))?;
            let place_id = id(place)?;
            let meta = asset_request(request)?;
            if meta.get("assetId").and_then(Value::as_str) != Some(*place) {
                return Err(bad_request("request.assetId must be the asset's id."));
            }
            if !world.places.contains_key(&place_id) {
                return Err(not_found("Asset"));
            }
            let mask: Vec<&str> = request
                .query("updateMask")
                .unwrap_or_default()
                .split(',')
                .filter(|field| !field.is_empty())
                .collect();
            let mut changed = Map::new();
            changed.insert("path".into(), json!(format!("assets/{place_id}")));
            changed.insert("assetId".into(), json!(place_id.to_string()));
            for field in mask {
                match field {
                    "icon" => {
                        let icon = meta.get("icon").and_then(Value::as_str).unwrap_or("");
                        if !icon.is_empty() {
                            world.open_use_image(icon)?;
                        }
                        if let Some(place) = world.places.get_mut(&place_id) {
                            place.icon = (!icon.is_empty()).then(|| icon.to_owned());
                        }
                        changed.insert("icon".into(), json!(icon));
                    }
                    "previews" => {
                        let previews = meta
                            .get("previews")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        for preview in &previews {
                            let asset = preview.get("asset").and_then(Value::as_str);
                            world.open_use_image(asset.unwrap_or_default())?;
                        }
                        if let Some(place) = world.places.get_mut(&place_id) {
                            place.previews = previews.clone();
                        }
                        changed.insert("previews".into(), json!(previews));
                    }
                    other => {
                        return Err(bad_request(&format!(
                            "the fake does not expect {other} in an asset update."
                        )))
                    }
                }
            }
            Ok(Reply::ok(json!({
                "path": format!("operations/update-{place_id}"),
                "operationId": format!("update-{place_id}"),
                "done": true,
                "response": changed,
            })))
        }

        // ------------------------------------------------------------ game passes
        ("POST", ["apis", "game-passes", "v1", "universes", universe, "game-passes"]) => {
            world.admit(request, Access::KeyOrCookie(&["game-pass:write"]))?;
            let universe_id = id(universe)?;
            world.require_universe(universe_id)?;
            if request.text("name").is_none() {
                return Err(bad_request("name is required."));
            }
            let blank = Sellable {
                id: 0,
                universe_id,
                name: String::new(),
                description: String::new(),
                for_sale: false,
                price: None,
                managed_pricing: false,
                icon_asset_id: None,
                icon_sha256: None,
            };
            let mut pass = world.write_sellable(request, blank)?;
            pass.id = world.next_id();
            let body = World::pass_json(&pass);
            world.passes.insert(pass.id, pass);
            Ok(Reply::ok(body))
        }
        ("GET", ["apis", "game-passes", "v1", "universes", universe, "game-passes", "creator"]) => {
            world.admit(request, Access::KeyOrCookie(&["game-pass:read"]))?;
            let universe_id = id(universe)?;
            let passes: Vec<Value> = world
                .passes
                .values()
                .filter(|pass| pass.universe_id == universe_id)
                .map(World::pass_json)
                .collect();
            Ok(Reply::ok(
                json!({"gamePasses": passes, "nextPageToken": null}),
            ))
        }
        (
            "GET",
            ["apis", "game-passes", "v1", "universes", universe, "game-passes", pass, "creator"],
        ) => {
            world.admit(request, Access::KeyOrCookie(&["game-pass:read"]))?;
            let universe_id = id(universe)?;
            let pass = world
                .passes
                .get(&id(pass)?)
                .filter(|pass| pass.universe_id == universe_id)
                .ok_or_else(|| Reply::with(404, json!({"errorCode": "PassNotFound"})))?;
            Ok(Reply::ok(World::pass_json(pass)))
        }
        ("PATCH", ["apis", "game-passes", "v1", "universes", universe, "game-passes", pass]) => {
            world.admit(request, Access::KeyOrCookie(&["game-pass:write"]))?;
            let universe_id = id(universe)?;
            let current = world
                .passes
                .get(&id(pass)?)
                .filter(|pass| pass.universe_id == universe_id)
                .cloned()
                .ok_or_else(|| Reply::with(404, json!({"errorCode": "PassNotFound"})))?;
            let updated = world.write_sellable(request, current)?;
            world.passes.insert(updated.id, updated);
            Ok(Reply::empty(204))
        }

        // ------------------------------------------------------------ developer products
        (
            "POST",
            ["apis", "developer-products", "v2", "universes", universe, "developer-products"],
        ) => {
            world.admit(request, Access::KeyOrCookie(&["developer-product:write"]))?;
            let universe_id = id(universe)?;
            world.require_universe(universe_id)?;
            if request.text("name").is_none() {
                return Err(bad_request("name is required."));
            }
            let blank = Sellable {
                id: 0,
                universe_id,
                name: String::new(),
                description: String::new(),
                for_sale: false,
                price: None,
                managed_pricing: false,
                icon_asset_id: None,
                icon_sha256: None,
            };
            let mut product = world.write_sellable(request, blank)?;
            duplicate_product_name(world, &product)?;
            product.id = world.next_id();
            let body = World::product_json(&product);
            world.products.insert(product.id, product);
            Ok(Reply::ok(body))
        }
        (
            "GET",
            ["apis", "developer-products", "v2", "universes", universe, "developer-products", "creator"],
        ) => {
            world.admit(request, Access::KeyOrCookie(&["developer-product:read"]))?;
            let universe_id = id(universe)?;
            let products: Vec<Value> = world
                .products
                .values()
                .filter(|product| product.universe_id == universe_id)
                .map(World::product_json)
                .collect();
            Ok(Reply::ok(
                json!({"developerProducts": products, "nextPageToken": null}),
            ))
        }
        (
            "GET",
            ["apis", "developer-products", "v2", "universes", universe, "developer-products", product, "creator"],
        ) => {
            world.admit(request, Access::KeyOrCookie(&["developer-product:read"]))?;
            let universe_id = id(universe)?;
            let product = world
                .products
                .get(&id(product)?)
                .filter(|product| product.universe_id == universe_id)
                .ok_or_else(|| Reply::with(404, json!({"errorCode": "ProductNotFound"})))?;
            Ok(Reply::ok(World::product_json(product)))
        }
        (
            "PATCH",
            ["apis", "developer-products", "v2", "universes", universe, "developer-products", product],
        ) => {
            world.admit(request, Access::KeyOrCookie(&["developer-product:write"]))?;
            let universe_id = id(universe)?;
            let current = world
                .products
                .get(&id(product)?)
                .filter(|product| product.universe_id == universe_id)
                .cloned()
                .ok_or_else(|| Reply::with(404, json!({"errorCode": "ProductNotFound"})))?;
            let updated = world.write_sellable(request, current)?;
            duplicate_product_name(world, &updated)?;
            world.products.insert(updated.id, updated);
            Ok(Reply::empty(204))
        }

        // ------------------------------------------------------------ badges
        ("GET", ["badges", "v1", "badges", "metadata"]) => {
            world.admit(request, Access::Public)?;
            Ok(Reply::ok(json!({
                "badgeCreationPrice": BADGE_PRICE,
                "maxBadgeNameLength": 50,
                "maxBadgeDescriptionLength": 1000,
                "defaultBadgeIconImageId": 1,
            })))
        }
        ("GET", ["badges", "v1", "universes", _universe, "free-badges-quota"]) => {
            world.admit(request, Access::Public)?;
            // A bare integer.
            Ok(Reply::ok(json!(world.free_badge_quota)))
        }
        ("GET", ["badges", "v1", "universes", universe, "badges"]) => {
            world.admit(request, Access::Public)?;
            let universe_id = id(universe)?;
            let data: Vec<Value> = world
                .badges
                .values()
                .filter(|badge| badge.universe_id == universe_id)
                .map(|badge| world.badge_json(badge))
                .collect();
            Ok(Reply::ok(json!({
                "previousPageCursor": null, "nextPageCursor": null, "data": data,
            })))
        }
        ("GET", ["badges", "v1", "badges", badge]) => {
            world.admit(request, Access::Public)?;
            let badge = world
                .badges
                .get(&id(badge)?)
                .ok_or_else(|| Reply::errors(404, 1, "Badge is invalid or does not exist."))?;
            Ok(Reply::ok(world.badge_json(badge)))
        }
        ("POST", ["apis", "legacy-badges", "v1", "universes", universe, "badges"]) => {
            world.admit(
                request,
                Access::Key(&["legacy-universe.badge:manage-and-spend-robux"]),
            )?;
            // The API-key proxy takes the part names of the spec and an integer payment source.
            create_badge(world, request, id(universe)?, "", &["1", "2"])
        }
        ("POST", ["badges", "v1", "universes", universe, "badges"]) => {
            world.admit(request, Access::Cookie)?;
            create_badge(
                world,
                request,
                id(universe)?,
                "request.",
                &["User", "Group"],
            )
        }
        ("PATCH", ["apis", "legacy-badges", "v1", "badges", badge]) => {
            world.admit(request, Access::Key(&["legacy-universe.badge:write"]))?;
            update_badge(world, request, id(badge)?)
        }
        ("PATCH", ["badges", "v1", "badges", badge]) => {
            world.admit(request, Access::Cookie)?;
            update_badge(world, request, id(badge)?)
        }
        ("POST", ["apis", "legacy-publish", "v1", "badges", badge, "icon"]) => {
            world.admit(request, Access::Key(&["legacy-badge:manage"]))?;
            badge_icon(world, request, id(badge)?, "Files")
        }
        ("POST", ["publish", "v1", "badges", badge, "icon"]) => {
            world.admit(request, Access::Cookie)?;
            badge_icon(world, request, id(badge)?, "request.files")
        }

        // ------------------------------------------------------------ notification strings
        ("POST", ["apis", "notifications", "v1", "developer-configuration", action]) => {
            world.admit(
                request,
                Access::KeyOrCookie(&["universe.notification-string:write"]),
            )?;
            let body = json_body(request)?;
            let text = |name: &str| body.get(name).and_then(Value::as_str).map(str::to_owned);
            match *action {
                "create-notification" => {
                    let (Some(universe_id), Some(name), Some(content)) = (
                        body.get("universeId").and_then(Value::as_u64),
                        text("name"),
                        text("content"),
                    ) else {
                        return Err(bad_request("universeId, name and content are required."));
                    };
                    world.require_universe(universe_id)?;
                    let notification_id =
                        format!("3f2c9d1e-0000-4000-8000-{:012}", world.next_id());
                    world.notifications.push(Notification {
                        id: notification_id.clone(),
                        universe_id,
                        name,
                        content,
                        archived: false,
                    });
                    Ok(Reply::ok(json!({"id": notification_id})))
                }
                "update-notification" | "archive-notification" => {
                    let wanted = text("id").ok_or_else(|| bad_request("id is required."))?;
                    let notification = world
                        .notifications
                        .iter_mut()
                        .find(|notification| notification.id == wanted)
                        .ok_or_else(|| not_found("Notification string"))?;
                    if *action == "archive-notification" {
                        notification.archived = true;
                    } else {
                        if let Some(name) = text("name") {
                            notification.name = name;
                        }
                        if let Some(content) = text("content") {
                            notification.content = content;
                        }
                    }
                    Ok(Reply::empty(200))
                }
                _ => Err(Reply::not_routed(request)),
            }
        }
        (
            "GET",
            ["apis", "notifications", "v1", "developer-configuration", "experience-notifications-list"],
        ) => {
            world.admit(
                request,
                Access::KeyOrCookie(&["universe.notification-string:read"]),
            )?;
            let universe_id = id(request.query("UniverseId").unwrap_or_default())?;
            let configs: Vec<Value> = world
                .notifications
                .iter()
                .filter(|n| n.universe_id == universe_id && !n.archived)
                .map(|n| json!({"id": n.id, "name": n.name, "content": n.content}))
                .collect();
            Ok(Reply::ok(json!({
                "notificationStringConfigs": configs,
                "previousPageCursor": null,
                "nextPageCursor": null,
            })))
        }
        (
            "GET",
            ["apis", "notifications", "v1", "developer-configuration", "experience-notification"],
        ) => {
            world.admit(
                request,
                Access::KeyOrCookie(&["universe.notification-string:read"]),
            )?;
            let wanted = request.query("Id").unwrap_or_default();
            let n = world
                .notifications
                .iter()
                .find(|n| n.id == wanted)
                .ok_or_else(|| not_found("Notification string"))?;
            Ok(Reply::ok(
                json!({"id": n.id, "name": n.name, "content": n.content}),
            ))
        }

        // ------------------------------------------------------------ asset aliases
        ("GET", ["apis", "content-aliases-api", "v1", "universes", "get-aliases"]) => {
            world.admit(request, Access::Cookie)?;
            let universe_id = id(request.query("universeId").unwrap_or_default())?;
            // One page holds everything; later pages are empty and final.
            let first_page = request.query("page") == Some("1");
            let aliases: Vec<Value> = world
                .aliases
                .iter()
                .filter(|alias| first_page && alias.universe_id == universe_id)
                .map(|alias| {
                    json!({
                        "Name": alias.name, "TargetId": alias.target_id, "Asset": {"TypeId": 1},
                    })
                })
                .collect();
            Ok(Reply::ok(json!({"Aliases": aliases, "FinalPage": true})))
        }
        ("POST", ["apis", "content-aliases-api", "v1", "universes", action]) => {
            world.admit(request, Access::Cookie)?;
            // Everything is in the query string.
            no_body(request)?;
            let universe_id = id(request.query("universeId").unwrap_or_default())?;
            world.require_universe(universe_id)?;
            let name = request
                .query("name")
                .filter(|name| !name.is_empty())
                .ok_or_else(|| bad_request("name is required."))?
                .to_owned();
            let position = |world: &World, name: &str| {
                world
                    .aliases
                    .iter()
                    .position(|alias| alias.universe_id == universe_id && alias.name == name)
            };
            match *action {
                "create-alias" => {
                    let target_id = id(request.query("targetId").unwrap_or_default())?;
                    if request.query("type") != Some("1") {
                        return Err(bad_request("type must be 1."));
                    }
                    if position(world, &name).is_some() {
                        return Err(Reply::errors(409, 0, "The alias already exists."));
                    }
                    world.aliases.push(Alias {
                        universe_id,
                        name,
                        target_id,
                    });
                }
                "update-alias" => {
                    let target_id = id(request.query("targetId").unwrap_or_default())?;
                    let old_name = request.query("oldName").unwrap_or_default();
                    let index = position(world, old_name).ok_or_else(|| not_found("Alias"))?;
                    world.aliases[index].name = name;
                    world.aliases[index].target_id = target_id;
                }
                "delete-alias" => {
                    let index = position(world, &name).ok_or_else(|| not_found("Alias"))?;
                    world.aliases.remove(index);
                }
                _ => return Err(Reply::not_routed(request)),
            }
            Ok(Reply::empty(200))
        }

        // ------------------------------------------------------------ creator configs
        (
            _,
            ["apis", "creator-configs-public-api", "v1", "configs", "universes", universe, "repositories", rest @ ..],
        ) => configs(world, request, id(universe)?, rest),

        // ------------------------------------------------------------ secrets
        ("GET", ["apis", "cloud", "v2", "universes", universe, "secrets", "public-key"]) => {
            world.admit(request, Access::Key(&["universe.secret:read"]))?;
            world.require_universe(id(universe)?)?;
            let public_key = secrets_key().public_key();
            Ok(Reply::ok(json!({
                // The public key travels in the `secret` field.
                "secret": base64::engine::general_purpose::STANDARD.encode(public_key.as_bytes()),
                "key_id": SECRETS_KEY_ID,
            })))
        }
        ("GET", ["apis", "cloud", "v2", "universes", universe, "secrets"]) => {
            world.admit(request, Access::Key(&["universe.secret:read"]))?;
            let universe_id = id(universe)?;
            let secrets: Vec<Value> = world
                .secrets
                .iter()
                .filter(|secret| secret.universe_id == universe_id)
                .map(secret_json)
                .collect();
            Ok(Reply::ok(json!({
                "secrets": secrets, "nextPageCursor": null, "previousPageCursor": null,
            })))
        }
        ("POST", ["apis", "cloud", "v2", "universes", universe, "secrets"]) => {
            world.admit(request, Access::Key(&["universe.secret:write"]))?;
            let universe_id = id(universe)?;
            world.require_universe(universe_id)?;
            let body = json_body(request)?;
            let name = body
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("id is required."))?
                .to_owned();
            if world
                .secrets
                .iter()
                .any(|secret| secret.universe_id == universe_id && secret.name == name)
            {
                return Err(Reply::cloud(409, "ABORTED", "The secret already exists."));
            }
            let secret = Secret {
                universe_id,
                name,
                domain: body
                    .get("domain")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                plaintext: unseal(&body)?,
            };
            let answer = secret_json(&secret);
            world.secrets.push(secret);
            Ok(Reply::with(201, answer))
        }
        ("PATCH", ["apis", "cloud", "v2", "universes", universe, "secrets", name]) => {
            world.admit(request, Access::Key(&["universe.secret:write"]))?;
            let universe_id = id(universe)?;
            let body = json_body(request)?;
            let plaintext = unseal(&body)?;
            let secret = world
                .secrets
                .iter_mut()
                .find(|secret| secret.universe_id == universe_id && secret.name == *name)
                .ok_or_else(|| not_found("Secret"))?;
            secret.plaintext = plaintext;
            secret.domain = body
                .get("domain")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Ok(Reply::ok(secret_json(secret)))
        }
        ("DELETE", ["apis", "cloud", "v2", "universes", universe, "secrets", name]) => {
            world.admit(request, Access::Key(&["universe.secret:write"]))?;
            let universe_id = id(universe)?;
            let index = world
                .secrets
                .iter()
                .position(|secret| secret.universe_id == universe_id && secret.name == *name)
                .ok_or_else(|| not_found("Secret"))?;
            world.secrets.remove(index);
            Ok(Reply::ok(json!({})))
        }

        _ => Err(Reply::not_routed(request)),
    }
}

fn set_active(world: &mut World, universe_id: u64, active: bool) -> Outcome {
    let universe = world
        .universes
        .get_mut(&universe_id)
        .ok_or_else(|| Reply::errors(400, 1, "The universe does not exist."))?;
    universe.active = active;
    if active {
        universe.activations += 1;
    } else {
        universe.deactivations += 1;
    }
    Ok(Reply::ok(json!({})))
}

/// Product names are unique within an experience.
fn duplicate_product_name(world: &World, candidate: &Sellable) -> Result<(), Reply> {
    let taken = world.products.values().any(|product| {
        product.universe_id == candidate.universe_id
            && product.id != candidate.id
            && product.name == candidate.name
    });
    if taken {
        return Err(Reply::with(
            409,
            json!({
                "errorCode": "DuplicateProductName",
                "errorMessage": "A developer product with this name already exists.",
                "field": "name",
            }),
        ));
    }
    Ok(())
}

/// `prefix` is `""` on the API-key proxy and `request.` on `badges.roblox.com`.
fn create_badge(
    world: &mut World,
    request: &Recorded,
    universe_id: u64,
    prefix: &str,
    payment_sources: &[&str],
) -> Outcome {
    world.require_universe(universe_id)?;
    let part = |name: &str| request.text(&format!("{prefix}{name}"));
    let name = part("name")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Reply::errors(400, 14, "The badge name is invalid."))?;
    let payment = part("paymentSourceType").unwrap_or_default();
    if !payment_sources.contains(&payment.as_str()) {
        return Err(Reply::errors(400, 16, "The payment source is invalid."));
    }
    let cost = if world.free_badge_quota > 0 {
        0
    } else {
        BADGE_PRICE
    };
    let expected: Option<u64> = part("expectedCost").and_then(|cost| cost.parse().ok());
    if expected != Some(cost) {
        return Err(Reply::errors(
            400,
            18,
            "Expected badge cost is different from the actual badge cost.",
        ));
    }
    let enabled = match part("isActive") {
        Some(flag) => parse_bool(&flag)?,
        None => true,
    };
    let owner = world.require_universe(universe_id)?.owner;
    let icon_image_id = match request.part(&format!("{prefix}files")) {
        Some(icon) => world.store_image(icon, owner),
        // Roblox's default badge icon.
        None => 1,
    };
    if cost == 0 {
        world.free_badge_quota -= 1;
    } else {
        world.robux_spent += cost;
    }
    let badge = Badge {
        id: world.next_id(),
        universe_id,
        name,
        description: part("description").unwrap_or_default(),
        enabled,
        icon_image_id,
        paid: cost,
    };
    let body = world.badge_json(&badge);
    world.badges.insert(badge.id, badge);
    Ok(Reply::ok(body))
}

fn update_badge(world: &mut World, request: &Recorded, badge_id: u64) -> Outcome {
    let body = json_body(request)?;
    let badge = world
        .badges
        .get_mut(&badge_id)
        .ok_or_else(|| Reply::errors(404, 1, "Badge is invalid or does not exist."))?;
    // The legacy PATCH has no documented partial form: a field that is left out is not kept.
    badge.name = body
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Reply::errors(400, 14, "The badge name is invalid."))?
        .to_owned();
    badge.description = body
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    badge.enabled = body
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(Reply::ok(json!({})))
}

fn badge_icon(world: &mut World, request: &Recorded, badge_id: u64, part: &str) -> Outcome {
    let icon = request
        .part(part)
        .ok_or_else(|| Reply::errors(400, 0, "No file was uploaded."))?;
    let universe_id = world
        .badges
        .get(&badge_id)
        .ok_or_else(|| Reply::errors(404, 1, "Badge is invalid or does not exist."))?
        .universe_id;
    let owner = world.require_universe(universe_id)?.owner;
    let asset_id = world.store_image(icon, owner);
    if let Some(badge) = world.badges.get_mut(&badge_id) {
        badge.icon_image_id = asset_id;
    }
    Ok(Reply::ok(json!({"targetId": asset_id})))
}

fn secret_json(secret: &Secret) -> Value {
    // Never the content: Roblox does not give a secret back.
    json!({
        "id": secret.name,
        "key_id": SECRETS_KEY_ID,
        "domain": secret.domain,
        "create_time": TIME,
        "update_time": TIME,
    })
}

/// Opens the sealed box of a secret write, as Roblox does with the universe's private key.
fn unseal(body: &Map<String, Value>) -> Result<String, Reply> {
    if body.get("key_id").and_then(Value::as_str) != Some(SECRETS_KEY_ID) {
        return Err(bad_request("key_id is not the current key."));
    }
    let sealed = body
        .get("secret")
        .and_then(Value::as_str)
        .and_then(|secret| {
            base64::engine::general_purpose::STANDARD
                .decode(secret)
                .ok()
        })
        .ok_or_else(|| bad_request("secret is not base64."))?;
    let plaintext = secrets_key()
        .unseal(&sealed)
        .map_err(|_| bad_request("secret cannot be decrypted with the universe's key."))?;
    String::from_utf8(plaintext).map_err(|_| bad_request("secret is not text."))
}

/// `…/repositories/{repository}[/draft|/draft:overwrite|/publish]`.
fn configs(world: &mut World, request: &Recorded, universe_id: u64, rest: &[&str]) -> Outcome {
    let read = Access::Key(&["universe:read"]);
    let write = Access::Key(&["universe:write"]);
    let method = request.method.as_str();
    let (repository, action) = match rest {
        [repository] => (*repository, ""),
        [repository, action] => (*repository, *action),
        _ => return Err(Reply::not_routed(request)),
    };
    match (method, action) {
        ("GET", "") | ("GET", "draft") => world.admit(request, read)?,
        ("PATCH", "draft") | ("PUT", "draft:overwrite") | ("POST", "publish") => {
            world.admit(request, write)?
        }
        _ => return Err(Reply::not_routed(request)),
    }
    world.require_universe(universe_id)?;
    let repo = world
        .configs
        .entry((universe_id, repository.to_owned()))
        .or_default();
    // A stale hash means somebody else changed the draft in between.
    let check_hash = |body: &Map<String, Value>, current: String| match body.get("draftHash") {
        Some(Value::String(hash)) if *hash != current => Err(Reply::cloud(
            409,
            "ABORTED",
            "The draft was changed by someone else.",
        )),
        _ => Ok(()),
    };
    match (method, action) {
        ("GET", "") => Ok(Reply::ok(json!({
            "metadata": {"configVersion": repo.version},
            "entries": repo.entries,
        }))),
        ("GET", "draft") => {
            let entries: Map<String, Value> = repo
                .draft
                .iter()
                .map(|(key, value)| (key.clone(), json!({"value": value, "description": ""})))
                .collect();
            Ok(Reply::ok(
                json!({"draftHash": repo.draft_hash(), "entries": entries}),
            ))
        }
        ("PATCH", "draft") => {
            let body = json_body(request)?;
            check_hash(&body, repo.draft_hash())?;
            let entries = body
                .get("entries")
                .and_then(Value::as_object)
                .ok_or_else(|| bad_request("entries is required."))?;
            for (key, value) in entries {
                repo.draft.insert(key.clone(), value.clone());
            }
            repo.draft_revision += 1;
            Ok(Reply::ok(json!({"draftHash": repo.draft_hash()})))
        }
        ("PUT", "draft:overwrite") => {
            let body = json_body(request)?;
            check_hash(&body, repo.draft_hash())?;
            let entries = body
                .get("entries")
                .and_then(Value::as_object)
                .ok_or_else(|| bad_request("entries is required."))?;
            // The payload is the final state: published keys it leaves out are removed.
            let mut draft: Map<String, Value> = repo
                .entries
                .keys()
                .map(|key| (key.clone(), Value::Null))
                .collect();
            for (key, value) in entries {
                draft.insert(key.clone(), value.clone());
            }
            repo.draft = draft;
            repo.draft_revision += 1;
            Ok(Reply::ok(json!({"draftHash": repo.draft_hash()})))
        }
        ("POST", "publish") => {
            let body = json_body(request)?;
            check_hash(&body, repo.draft_hash())?;
            let strategy = match body.get("deploymentStrategy").and_then(Value::as_str) {
                Some(strategy @ ("Immediate" | "GradualRollout")) => strategy.to_owned(),
                _ => return Err(bad_request("deploymentStrategy is not valid.")),
            };
            if repo.draft.is_empty() {
                return Err(bad_request("There is no draft to publish."));
            }
            for (key, value) in std::mem::take(&mut repo.draft) {
                if value.is_null() {
                    repo.entries.remove(&key);
                } else {
                    repo.entries.insert(key, value);
                }
            }
            repo.version += 1;
            repo.draft_revision += 1;
            repo.publishes.push(strategy);
            Ok(Reply::ok(json!({"configVersion": repo.version})))
        }
        _ => Err(Reply::not_routed(request)),
    }
}
