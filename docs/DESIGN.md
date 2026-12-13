# neomantle design

neomantle is a modern rewrite of [Mantle](https://github.com/blake-mealey/mantle): a declarative
infrastructure-as-code tool for Roblox experiences. A YAML file describes an experience (places,
settings, icon, thumbnails, passes, products, badges, assets, configs, secrets) and `neomantle
deploy` makes Roblox match it.

The difference from Mantle is the transport. Mantle drove the legacy web APIs with a
`.ROBLOSECURITY` cookie and used Open Cloud only for place publishing. neomantle uses **Open Cloud
(API key) for everything it covers** and the cookie only where Roblox offers no API-key route.

This file is the contract between the crates. If code and this file disagree, fix one of them in
the same change.

## 1. Principles

1. **Open Cloud first.** Each operation lists its routes in order: native Open Cloud, then
   `apis.roblox.com/legacy-*` proxies that accept API keys, then the cookie. The first route the
   available credentials can satisfy is used.
2. **Cookie-free when possible.** A config that only uses API-key-capable features must deploy with
   no cookie present. The cookie is resolved lazily, only when an operation needs it.
3. **Unset means unmanaged.** A setting absent from the config is not touched on Roblox. (Mantle
   wrote its own defaults for every absent setting.) This is what lets cookie-only settings stay
   out of a deploy, and what makes adopting an existing experience safe.
4. **Say what is needed.** Before changing anything, neomantle reports which API-key scopes each
   planned operation needs, which are missing, and which operations need a cookie and why.
5. **Never lose state.** State is written atomically after every successful resource operation.
   A failed resource keeps its previous state and its dependents are skipped, not guessed at.
6. **No surprises with money.** Anything that costs Robux fails unless `--allow-purchases` is set.
7. **No secrets in logs or state.** API keys, cookies and secret values are never printed; state
   stores only hashes of secret values.

## 2. Workspace

| Crate | Owns | Depends on |
|---|---|---|
| `neomantle_core` | The frozen contract: `ResourceSpec`, `ResourceState`, `Provider`, kind names (`src/resource.rs`) | — |
| `neomantle_api` | HTTP transport, auth, error model, one module per Roblox API family | — |
| `neomantle_config` | `neomantle.yml` types, loading, environment resolution, typed resource inputs/outputs, the desired graph, JSON schema | core |
| `neomantle_engine` | Plan, apply, destroy, import, refresh; state file format and backends | core |
| `neomantle_roblox` | `RobloxProvider`: one module per resource kind, calling `neomantle_api` | api, config, core |
| `neomantle` | The CLI binary | all |

`neomantle_engine` knows nothing about Roblox and `neomantle_config` knows nothing about HTTP.
Resource `inputs` / `outputs` cross crate boundaries as `serde_json::Value` objects with camelCase
keys; the typed structs live in `neomantle_config::types` and are (de)serialized at the edges.

## 3. Credentials and routing

### 3.1 Sources

| Credential | Lookup order |
|---|---|
| API key | env var named by `auth.apiKeyEnv` in the config if set; otherwise `NEOMANTLE_API_KEY`, `ROBLOX_API_KEY`, `MANTLE_OPEN_CLOUD_API_KEY` |
| Cookie | env var named by `auth.cookieEnv` if set, otherwise `ROBLOSECURITY`; then, only if an operation actually needs a cookie, the local Roblox Studio login (as Mantle's `rbx_cookie` does) |

The cookie value may be given bare or with the `_|WARNING:-DO-NOT-SHARE-THIS...|_` prefix; both work.

### 3.2 Key introspection

`POST https://apis.roblox.com/api-keys/v1/introspect` with `{"apiKey": "<key>"}` (no `x-api-key`
header) returns the key's name, `authorizedUserId`, `enabled`, `expired`, and scopes in split form:

```json
{"name":"Publish Key","authorizedUserId":123,"enabled":true,"expired":false,
 "scopes":[{"name":"universe-places","operations":["write"],"universeIds":["111","222"]},
           {"name":"asset","operations":["read","write"],"groupIds":["7000001"]},
           {"name":"asset-permissions","operations":["write"]}]}
```

Verified against the live API. A scope string `universe-places:write` matches the entry with
`name == "universe-places"` whose `operations` contains `write`. If the entry has `universeIds`,
`groupIds` or `userIds`, the target id must be in the list or the list must contain `"*"`; an
entry with no id list applies to everything. The introspection result is fetched once per run and
cached. If introspection itself fails (network, unexpected shape) the key is treated as having
unknown scopes: API-key routes are attempted and a 401/403 falls through to the cookie route when
one exists.

### 3.3 Route selection

Every endpoint function in `neomantle_api` declares its routes. Selection for one call:

1. API-key route: usable if a key is configured and introspection does not rule the scope out.
2. Cookie route (if the endpoint has one): usable if a cookie can be resolved.
3. Otherwise fail with `ApiError::MissingAuth` naming the operation, the scope(s) to add to the
   key, and whether a cookie would also work.

If the API-key route rejects the key itself, and a cookie route exists and a cookie is available,
the call is retried once on the cookie route and a warning is logged naming the missing scope.
"Rejects the key" is narrow on purpose: 401, a body saying `Scope not authorized` or
`INSUFFICIENT_SCOPE`, or the Assets API's `PERMISSION_DENIED` / `User not authenticated`. Any other
403 (for example "you cannot spend this group's funds") is an error, not a reason to switch
identity; the broader match on "permission"-style messages applies only while the key's scopes are
unknown. A multi-step operation (upload an image, then attach it) may fall back only if its first
request is rejected, before anything was changed. Badge creation, which can spend Robux, never
falls back once its request was sent.

### 3.4 Cookie mechanics

Cookie requests send `Cookie: .ROBLOSECURITY=<value>` and `User-Agent: Roblox/WinInet`, cache the
`X-CSRF-TOKEN` response header, and on a 403 that carries a new token rebuild the request and retry
once. A redirect to a login page means the cookie is invalid.

### 3.5 Transport rules (all routes)

- Timeouts: 30 s connect, 120 s per request (600 s for place uploads).
- 429: honour `retry-after` (seconds), else exponential backoff 1, 2, 4, 8, 16 s with jitter; at
  most 6 attempts. 500/502/503/504 and connection errors: same backoff, at most 4 attempts.
  Non-idempotent requests are **not** retried on 5xx or connection errors after the request was
  sent, only on 429: every create, place publishing, server restarts, and any upload that makes a
  new asset or version (icons, thumbnails, model content). Place publishing is additionally
  retried twice on HTTP 400, which Roblox intermittently returns for valid files.
- Errors are parsed tolerantly, in this order: `errors[]` array → `errors{}` object →
  `code`/`message` → `error`/`message` (also the nested `error: {code, message}`) →
  `errorCode`/`errorMessage` → `title`/`detail` → raw text.
- Long-running operations (`assets/v1/operations/{id}`, `cloud/v2/.../operations/...`) are polled
  with backoff 0.5, 1, 2, 4, 8 s capped at 8 s, for up to 5 minutes.
- Every request is logged at debug level as method + URL + status + route. Header values and
  bodies are never logged.

## 4. Coverage map

Scopes are in `name:operation` form. "Key" = API key works; "Cookie" = cookie only.

| Operation | Route 1 (API key) | Scope | Route 2 |
|---|---|---|---|
| Read universe / place | `GET /cloud/v2/universes/{u}`, `…/places/{p}` | none needed (`universe:read` if restricted) | — |
| List places | public `GET develop.roblox.com/v1/universes/{u}/places` | none | — |
| Update devices, private servers, voice chat, social links | `PATCH /cloud/v2/universes/{u}?updateMask=` | `universe:write` | — |
| Update place name, description, server size | `PATCH /cloud/v2/universes/{u}/places/{p}?updateMask=` | `universe.place:write` | — |
| Activate / deactivate | `POST /legacy-develop/v1/universes/{u}/activate\|deactivate` | `legacy-universe:manage` | cookie `develop.roblox.com/v1/universes/{u}/…` |
| Publish place file | `POST /universes/v1/{u}/places/{p}/versions?versionType=` | `universe-places:write` | — |
| Restart servers | `POST /cloud/v2/universes/{u}:restartServers` | `universe:write` | — |
| Upload asset | `POST /assets/v1/assets` + poll operation | `asset:read`, `asset:write` | — |
| Icon, thumbnails | `PATCH /assets/v1/assets/{startPlaceId}?updateMask=icon\|previews` | `asset:read`, `asset:write` | cookie `publish.roblox.com` / `develop.roblox.com` |
| Game passes | `/game-passes/v1/universes/{u}/game-passes…` | `game-pass:read`, `game-pass:write` | cookie, same URLs |
| Developer products | `/developer-products/v2/universes/{u}/developer-products…` | `developer-product:read`, `developer-product:write` | cookie, same URLs |
| Badge create | `POST /legacy-badges/v1/universes/{u}/badges` | `legacy-universe.badge:manage-and-spend-robux` | cookie `badges.roblox.com` |
| Badge update | `PATCH /legacy-badges/v1/badges/{id}` | `legacy-universe.badge:write` | cookie `badges.roblox.com` |
| Badge icon | `POST /legacy-publish/v1/badges/{id}/icon` | `legacy-badge:manage` | cookie `publish.roblox.com` |
| Badge list / get / cost / free quota | public `badges.roblox.com` | none | — |
| Notification strings | `/notifications/v1/developer-configuration/…` | `universe.notification-string:read`, `…:write` | cookie, same URLs |
| Grant asset use to universe | `PATCH /asset-permissions-api/v1/assets/permissions` | `asset-permissions:write` | cookie |
| Creator configs | `/creator-configs-public-api/v1/configs/universes/{u}/repositories/{repo}…` | `universe:read`, `universe:write` | — |
| Secrets | `/cloud/v2/universes/{u}/secrets…` | `universe.secret:read`, `universe.secret:write` | — |
| **Create experience** | — | — | **Cookie**: `POST apis.roblox.com/universes/v1/universes/create` |
| **Create / remove place** | — | — | **Cookie**: `apis.roblox.com/universes/v1/user/universes/{u}/places`, `…/remove-place` |
| **Genre, avatar settings, paid access, Studio API access, third-party permissions** | — | — | **Cookie**: `PATCH develop.roblox.com/v2/universes/{u}/configuration` |
| **Switching between public and friends-only** | — | — | **Cookie**, only when the value changes: `isFriendsOnly` in the same legacy configuration `PATCH` |
| **Allow copying, server fill** | — | — | **Cookie**: `PATCH develop.roblox.com/v2/places/{p}` |
| **Asset aliases** | — | — | **Cookie**: `apis.roblox.com/content-aliases-api/v1/universes/*-alias` |

Full request and response shapes are in the research file `api-reference.md` (see the task brief).

## 5. Config (`neomantle.yml`)

File lookup in the project directory, first match: `neomantle.yml`, `neomantle.yaml`, `mantle.yml`,
`mantle.yaml` (the last two with a note that the file is being read in compatibility mode). The
project argument may be a directory or a file path. All paths in the config are relative to the
config file's directory. Unknown keys are errors.

The schema is Mantle's with the changes listed in 5.2. Externally tagged enums as in Mantle
(`owner: personal`, `owner: { group: 123 }`).

```yaml
auth:                      # optional, new
  apiKeyEnv: PUBLISH_KEY   # env var holding the API key
  cookieEnv: ROBLOSECURITY # env var holding the cookie

owner: personal            # personal | { group: <id> }   default personal
payments: owner            # owner | personal | group     default owner
state: local               # local | { localKey: <name> } | { remote: { region, bucket, key, endpoint? } }

environments:
  - label: staging                    # required, unique (validated)
    branches: [main, "release/*"]     # git branch globs
    tagCommit: false
    targetNamePrefix: environmentLabel   # environmentLabel | { custom: "..." }
    targetAccess: private             # public | private | friends
    targetOverrides: { ... }          # an experience block, deep-merged last

target:
  experience:
    configuration:
      genre: all
      playableDevices: [computer, phone, tablet, console, vr]
      playability: private            # public | private | friends
      paidAccess: disabled            # disabled | { price: <robux> }
      privateServers: disabled        # disabled | free | { price: <robux> }
      enableStudioAccessToApis: false
      allowThirdPartySales: false
      allowThirdPartyTeleports: false
      avatarType: r15                 # r6 | r15 | playerChoice
      avatarAnimationType: playerChoice
      avatarCollisionType: outerBox
      avatarScaleConstraints: { height: { min: 0.9, max: 1.05 }, ... }
      avatarAssetOverrides: { face: <id>, ... }
    places:
      start:                          # required label
        file: build/game.rbxl
        versionType: published        # published | saved      new, default published
        configuration:
          name: My Game
          description: ...
          maxPlayerCount: 20
          allowCopying: false
          serverFill: robloxOptimized # robloxOptimized | maximum | { reservedSlots: <n> }
    icon: marketing/icon.png
    thumbnails:
      - marketing/thumb1.png
      - { file: marketing/thumb2.png, altText: "..." }   # object form is new
    socialLinks:
      - { title: Discord, url: "https://discord.gg/..." }
    products:
      gems100: { name: 100 Gems, description: ..., price: 99, icon: marketing/gems.png }
    passes:
      vip: { name: VIP, description: ..., price: 499, icon: marketing/vip.png }
    badges:
      welcome: { name: Welcome, description: ..., icon: marketing/badge.png, enabled: true }
    assets:
      - assets/*                       # glob
      - { file: marketing/logo.png, name: logo, alias: true }
    spatialVoice: { enabled: true }
    notifications:
      invite: { name: Invite, content: "{displayName} invited you to {experienceName}" }
    configs:                           # new: creator configs (ConfigService)
      mode: managed                    # managed | exclusive | seed
      strategy: immediate              # immediate | gradualRollout
      file: config/live.json           # optional JSON or YAML object, merged under `entries`
      entries: { economy: { ... } }
    secrets:                           # new: experience secrets (HttpService:GetSecret)
      MATCHMAKER_TOKEN: { env: MATCHMAKER_TOKEN, domain: "*.example.com" }
    restartServers:                    # new: post-deploy action, not a resource
      when: placeFileChanged           # never | placeFileChanged | always   default never
      bleedOffMinutes: 5               # optional, 1-60: soft restart
      closeAllVersions: false
    codegen:                           # new: generated ID files, written after deploy/import and by `codegen`
      - path: src/shared/ids.luau
        format: luau                   # optional: inferred from .luau/.lua/.json
        dts: true                      # optional: sibling .d.ts for roblox-ts (luau only)
        include: [products, passes]    # optional: omit for all sections
```

### 5.1 Environment resolution

As Mantle: with `--environment <label>` use that environment; otherwise match the current git
branch against each environment's `branches` globs, first match wins. No match is not an error:
log it and exit 0. Detached HEAD without `--environment` is a clear error.

Merge order for an environment: name prefix → access → `targetOverrides` (deep merge: mappings
merge per key, sequences and scalars replace, `null` in an override is ignored).

`targetNamePrefix` applies to each place's `configuration.name` **when a name is set**. A place
without a name stays unmanaged (Mantle invented "Untitled Game"; neomantle does not).

### 5.2 Differences from Mantle

| Area | Mantle | neomantle |
|---|---|---|
| Absent setting | Mantle's default is written to Roblox | Left alone |
| `playableDevices`, `privateServers`, `spatialVoice`, `socialLinks` | separate cookie resources | one Open Cloud call (`experienceSettings`) |
| `socialLinks` | several per site | one per site type (Open Cloud limit); two of a type is a config error |
| Thumbnails | one resource each plus an order resource | one ordered resource; `altText` supported |
| Product and badge icons | separate resources | part of the product / badge |
| Pass `icon` | required | optional |
| `assets[].alias` | always created (cookie) | opt-in per asset; ids come from `outputs` |
| Asset types | image, audio | image, audio, model (`.fbx .gltf .glb .rbxm .rbxmx`), video (`.mp4 .mov`) |
| `places.<label>.versionType` | — | `published` or `saved` |
| `configs`, `secrets`, `restartServers`, `auth` | — | new |
| Remote state | AWS regions enum | any S3-compatible store via `endpoint` |

## 6. Resources

Ids are `<kind>_<label>`; `singleton` for one-per-experience kinds. Asset ids use the file path
relative to the project with forward slashes, normalized (see the rules below) so one file has one
id however the config spells its path.

"Deps" are `dependsOn` ids. Every kind except `experience` and `asset` depends on
`experience_singleton`.

| Kind | Id | Inputs | Outputs | Deps (besides experience) |
|---|---|---|---|---|
| `experience` | `experience_singleton` | `groupId: u64?` | `universeId`, `startPlaceId` | — |
| `experienceActivation` | `…_singleton` | `isActive: bool`, `friendsOnly?` (`true` = only friends of a user owner / members of a group owner can play, `false` = public, absent = not managed) | `{}` | |
| `experienceSettings` | `…_singleton` | `desktopEnabled?`, `mobileEnabled?`, `tabletEnabled?`, `consoleEnabled?`, `vrEnabled?`, `privateServers?` (`"disabled"` \| `{"price": n}`; `free` is price 0), `voiceChatEnabled?`, `socialLinks?` (map type → `{title, uri}`) | `{}` | |
| `experienceLegacySettings` | `…_singleton` | `genre?`, `paidAccess?` (`"disabled"` \| `{"price": n}`), `studioAccessToApisAllowed?`, `allowThirdPartySales?`, `allowThirdPartyTeleports?`, `avatarType?`, `avatarAnimationType?`, `avatarCollisionType?`, `avatarScaleConstraints?`, `avatarAssetOverrides?` | `{}` | |
| `experienceIcon` | `…_singleton` | `filePath`, `fileHash` | `assetId` | `place_start` |
| `experienceThumbnails` | `…_singleton` | `thumbnails: [{filePath, fileHash, altText?}]` | `assetIds: {<fileHash>: <assetId>}` | `place_start` |
| `place` | `place_<label>` | `isStart: bool` | `placeId` | |
| `placeFile` | `placeFile_<label>` | `filePath`, `fileHash`, `versionType` | `version` | `place_<label>` |
| `placeSettings` | `placeSettings_<label>` | `name?`, `description?`, `maxPlayerCount?` | `{}` | `place_<label>` |
| `placeLegacySettings` | `placeLegacySettings_<label>` | `allowCopying?`, `socialSlotType?` (`Automatic`\|`Empty`\|`Custom`), `customSocialSlotsCount?` | `{}` | `place_<label>` |
| `gamePass` | `gamePass_<label>` | `name`, `description?`, `price: u32?` (always written; null = off sale: a pass without a `price` is taken off sale, as in Mantle), `iconFilePath?`, `iconFileHash?` | `gamePassId`, `iconAssetId?` | |
| `developerProduct` | `developerProduct_<label>` | `name`, `description?`, `price: u32`, `iconFilePath?`, `iconFileHash?` | `productId`, `iconAssetId?` | |
| `badge` | `badge_<label>` | `name`, `description?`, `enabled?`, `iconFilePath?`, `iconFileHash?` | `badgeId`, `iconAssetId?` | |
| `asset` | `asset_<path>` | `filePath`, `fileHash`, `assetType` (`image`\|`audio`\|`model`\|`video`), `name` | `assetId` | (none at all) |
| `assetAlias` | `assetAlias_<path>` | `name` (e.g. `Images/logo`) | `name` | `asset_<path>` |
| `notification` | `notification_<label>` | `name`, `content` | `id` | |
| `config` | `config_singleton` | `repository` (`InExperienceConfig`), `mode`, `strategy`, `entries: {key: json}` | `configVersion` | |
| `secret` | `secret_<name>` | `name`, `env`, `valueHash` (sha256 hex of the value, or null if the env var is unset), `domain?` | `{}` | |

Rules:

- A resource whose every optional input is absent is **not emitted**.
- An optional input (`name?`) that is absent in the config is absent in the inputs and is **never
  sent on an update**; `discover` and `read` report it only when the declared (or saved) inputs
  have it. This includes `description?` of passes, products and badges and `enabled?` of badges:
  Roblox needs a value when one is created, so create uses `""` / `true`, and afterwards an absent
  one is left as it is on Roblox.
- Settings kinds (`experienceSettings`, `experienceLegacySettings`, `placeSettings`,
  `placeLegacySettings`): create sends every declared field; an update sends only the fields whose
  value differs from the previously applied inputs (newly declared ones included) and makes no
  call when none does. Writing an unchanged value is not harmless (the private server price
  cancels subscriptions, the avatar type can shut servers down). A resource that now sits on
  another place (the start place changed) is written in full. `socialSlotType` and
  `customSocialSlotsCount` are sent together.
- A badge update always sends `name`, `description` and `enabled` together (the legacy `PATCH`
  has no documented partial form): declared values, and for an undeclared one what the badge has
  on Roblox (public read). Retiring a badge does the same with `enabled: false`.
- `fileHash` is the lowercase hex SHA-256 of the file's bytes.
- File paths in inputs are normalized lexically: forward slashes, `.` removed, `..` resolved
  without looking at the filesystem.
- `assets`: the path of a matched file is normalized as above and is its identity (compared
  without regard to case on Windows; the first spelling in the config stays the id), so one file
  is one resource. An entry that leaves the project directory (`..` beyond it, or an absolute path
  outside it) is a config error. A glob skips files whose extension is not a supported asset type
  (`Thumbs.db`, `.DS_Store`) with a warning; a file listed by name with such an extension is an
  error. An entry that matches no asset file is a **config error**, not an empty result: otherwise
  a build step that did not run would drop every asset from the graph and delete their aliases.
- Asset uploads send `expectedPrice: 0` unless `--allow-purchases` is set, so an upload that has a
  fee is refused by Roblox instead of charged. (The icon and thumbnail uploads are built inside
  `neomantle_api`.)
- Experience name and description are the start place's name and description (Roblox mirrors the
  root place onto the universe).
- `experienceActivation.isActive` comes from `playability` / `targetAccess`, and so does
  `experienceActivation.friendsOnly`: `public` → `{isActive: true, friendsOnly: false}`, `friends` →
  `{isActive: true, friendsOnly: true}`, `private` → `{isActive: false}` (friends-only not managed);
  absent → resource not emitted. Playability puts nothing into `experienceLegacySettings`. The
  provider checks the experience's current privacy with a public read and uses the cookie only when
  friends-only actually has to change. It reads **before** activating: when the cookie-only change
  is needed and no cookie is available, it fails with nothing changed. (An inactive experience
  does not report whether it is friends-only; that case is settled right after activating.)
- An `experienceActivation` with `isActive: true` has `orderAfter` = every `placeFile_*`: the
  engine skips a resource whose `orderAfter` target failed, so a failed publish keeps the
  experience from going live with the previous build. Deactivating waits for nothing.
- `placeFile_start` has `orderAfter` = every other `placeFile_*`, so the start place is published
  last and never teleports players into an older build of another place.
- `experienceSettings.socialLinks`, when present, is the complete set: site types missing from the
  map are removed on Roblox. Site type is inferred from the URL host (`facebook`, `twitter`
  (twitter.com or x.com), `youtube`, `twitch`, `discord` (discord.gg, discord.com), `robloxGroup`
  (roblox.com), `guilded`), accepting `www.` prefixes. On update the set is sent only when it
  changed.
- `secret`: on update, a `valueHash` of null (the variable is unset on this machine) leaves the
  secret alone: nothing is written and the outputs stay as they are. Roblox only accepts a new
  `domain` together with the value, so a changed domain without the value is an error naming the
  variable, as is a create without the value. `read` reports a secret that no longer exists with
  `valueHash: null` and no domain, so the next deploy that has the value creates it again.
- `assetAlias`: create lists the aliases first and, when the name exists, points that alias at the
  asset instead of creating a second one (`import` never adopts an alias: its asset cannot be
  discovered).

### 6.1 Replace and delete behaviour

| Kind | Replace when | Delete does |
|---|---|---|
| `experience` | `groupId` changes | Roblox cannot delete an experience, so delete tries to deactivate it (`legacy-universe:manage`, or cookie). Deactivated → Retired; no credential that can do it → Forgotten, left as it is; any other error fails the delete. Best effort: it needs no credential up front and never blocks. The old experience of a replace is deleted the same way |
| `experienceActivation` | never | Forgotten: removing `playability` / `targetAccess` from the config stops managing it, the experience stays as it is. (Destroying an environment still deactivates: that is the `experience` delete above) |
| `experienceSettings`, `…LegacySettings`, `placeSettings`, `placeLegacySettings` | never | Forgotten (values are left as they are) |
| `experienceIcon` | never | Forgotten |
| `experienceThumbnails` | never | Forgotten: removing `thumbnails` from the config leaves the thumbnails as they are (`thumbnails: []` is how to remove them) |
| `place` | never | start: Forgotten; others: removed from the universe (cookie) |
| `placeFile` | never | Forgotten |
| `gamePass` | never | Retired: taken off sale |
| `developerProduct` | never | Retired: taken off sale and renamed `zzz_DEPRECATED(<utc timestamp>)_<name>` (names are unique per universe) |
| `badge` | never | Retired: disabled |
| `asset` | `fileHash` or `assetType` changes, for image, audio, video (content is immutable); model updates in place | Forgotten (a published place may still reference it) |
| `assetAlias` | never (rename is an update) | Deleted, but only while the alias still points at the asset id of this entry's `asset` dependency (aliases are deleted by name, and after a file swap the name belongs to the new entry). Otherwise, or when that id is not known or the alias is gone, Forgotten |
| `notification` | never | Retired: archived |
| `config` | never | Forgotten |
| `secret` | never | Deleted |

When the universe id of the `experience` dependency changes (or the experience itself is about to
be created or replaced), every dependent is replaced. Anything else is an in-place update: another
dependency's outputs changing, and also a new `startPlaceId` in the same universe (someone changed
the start place in Studio and `refresh` recorded it). `Provider::replace_on_dependency_change`
answers "no replace" whenever it cannot tell that the universe changed.

`Provider::delete_auth_requirement(&ResourceState)` reports, without touching the network, what
the delete above needs. It is not what creating the resource needed:

| Delete of | Needs |
|---|---|
| every kind that is Forgotten (`experienceActivation` and `experienceThumbnails` included), the start `place`, and `experience` (best effort) | nothing |
| `place` (not the start place), `assetAlias` (listing, then deleting) | cookie |
| `gamePass` | `game-pass:write`, or cookie |
| `developerProduct` | `developer-product:write`, or cookie |
| `badge` | `legacy-universe.badge:write`, or cookie (the read before it is public) |
| `notification` | `universe.notification-string:write`, or cookie |
| `secret` | `universe.secret:write` |

## 7. Engine

Public surface of `neomantle_engine` (names are part of the contract; internals are free):

```rust
pub enum ActionKind { Create, Update, Replace, Delete, Noop }

pub struct FieldChange { pub path: String, pub before: Option<Value>, pub after: Option<Value> }

pub struct PlannedAction {
    pub id: ResourceId,
    pub kind: String,
    pub action: ActionKind,
    pub changes: Vec<FieldChange>,     // input differences, dotted paths
    pub because_of: Vec<ResourceId>,   // dependencies whose change causes this action
    pub auth: AuthRequirement,         // create/update requirement; for Delete the delete
                                       // requirement; AuthRequirement::None for Noop
    pub delete_auth: Option<AuthRequirement>,  // Replace only: what deleting the old resource
                                               // needs, when that is not None
}

pub struct Plan { pub actions: Vec<PlannedAction> }   // in execution order, Noops included

pub fn plan(desired: &[ResourceSpec], state: &[ResourceState], provider: &dyn Provider)
    -> Result<Plan, EngineError>;

pub async fn apply(desired: &[ResourceSpec], state: &mut Vec<ResourceState>, provider: &dyn Provider,
                   observer: &mut dyn ApplyObserver) -> ApplyReport;
pub async fn destroy(state: &mut Vec<ResourceState>, provider: &dyn Provider,
                     observer: &mut dyn ApplyObserver) -> ApplyReport;
pub async fn import(desired: &[ResourceSpec], provider: &dyn Provider, hints: &ImportHints,
                    observer: &mut dyn ApplyObserver) -> Result<Vec<ResourceState>, EngineError>;
pub async fn refresh(state: &mut Vec<ResourceState>, provider: &dyn Provider,
                     observer: &mut dyn ApplyObserver) -> ApplyReport;
```

`ApplyObserver` receives an event before and after each resource operation, and a
`checkpoint(&[ResourceState])` call after every successful operation so the caller can save state.
Before each resource the engine calls `stop_requested() -> Option<String>`; `Some(reason)` starts
nothing further, reports every remaining resource as `Skipped(reason)` and sets
`ApplyReport.error`. The operation in flight and its checkpoint always finish first. The CLI uses
this for Ctrl-C, and the state session uses it to stop a run whose state can no longer be saved.

### 7.1 Plan (offline, no network)

1. Validate the desired graph: unique ids, every `dependsOn` / `orderAfter` target exists, no
   cycles. Topologically sort by `dependsOn` + `orderAfter`, ties broken by the order in `desired`.
2. For each desired resource in order:
   - not in state → `Create`;
   - a hard dependency changed (it is planned `Create`/`Replace`, or its outputs in state differ
     from this entry's `appliedDependencies` record) and
     `provider.replace_on_dependency_change(kind, dep_kind, prev_outputs, next_outputs)` →
     `Replace`. `prev_outputs` is the record, else the dependency's state outputs; `next_outputs`
     is `None` when the dependency is planned `Create`/`Replace`. A dependency without a record is
     assumed current;
   - inputs differ and `provider.requires_replace` → `Replace`;
   - inputs differ → `Update`;
   - a hard dependency changed (not covered above) → `Update`. `because_of` lists exactly the
     changed dependencies;
   - otherwise `Noop`.
3. For each state resource not in desired → `Delete`, ordered after all creates/updates, in reverse
   topological order of the state graph (dependents before their dependencies).

Inputs are compared as JSON values, ignoring object key order.

`auth` comes from `provider.auth_requirement(spec)` for `Create`, `Update` and `Replace`, and from
`provider.delete_auth_requirement(state)` for `Delete`. A `Replace` needs both: `auth` is the
create requirement and `delete_auth` the delete requirement of the old resource (left out when it
is `None`). Serialized, the plan is camelCase throughout, `AuthRequirement` included:
`"auth": {"apiKey": {"scopes": ["game-pass:write"], "cookieFallback": true}}`, `"deleteAuth": …`.

### 7.2 Apply

Runs the plan in order, but decides each action again at execution time using the real outputs of
this run: a dependency whose outputs actually changed (compared with the previous state's outputs,
or with the outputs recorded in `appliedDependencies`)
turns a planned `Noop` into `Update` (or `Replace` per `replace_on_dependency_change`), and a
dependency planned to change whose outputs came back identical does not force anything.

- `Create` → `provider.create`; `Update` → `provider.update`; `Replace` → `provider.delete(prev)`
  then `provider.create` (a failed delete is logged and does not stop the create).
- On success the resource's state entry is replaced and `checkpoint` is called. The entry records
  `appliedDependencies`: the outputs of each hard dependency as passed to the provider. A resource
  that fails after its dependency changed therefore stays visibly stale and is retried by the next
  run. Missing records (imported entries) are filled from the run-start outputs. Deletes are given
  the recorded outputs.
- On failure the previous state entry (if any) is kept, the error is recorded, and every resource
  that depends on it (transitively, hard deps and `orderAfter`) is skipped with reason
  "dependency failed". Unrelated resources continue.
- Deletes run last. `DeleteOutcome::{Deleted, Retired, Forgotten}` all remove the state entry. A
  delete is skipped if a resource that depended on it failed to delete.
- `ApplyReport` lists per-resource results (`Created`, `Updated`, `Replaced`, `Deleted`,
  `Unchanged`, `Failed(error)`, `Skipped(reason)`) and `fn succeeded(&self) -> bool`. `error` is
  set, and `succeeded()` is false, when the graph is invalid or the run was stopped.

### 7.3 Import and refresh

`import` walks the desired graph in order and calls `provider.discover`; found resources become
state entries (inputs as read from Roblox), missing ones are left for the next deploy to create.
A resource whose dependency was not found is not looked up.

`refresh` calls `provider.read` for every state entry; `Some` replaces inputs/outputs, `None`
keeps the entry. `import` writes no `appliedDependencies`; `refresh` keeps them.

### 7.4 State

`.neomantle-state.yml` in the project dir (`<key>.neomantle-state.yml` for `localKey`):

```yaml
version: 1
environments:
  staging:
    resources:
      - id: experience_singleton
        kind: experience
        inputs: { groupId: 7000001 }
        outputs: { universeId: 4000000001, startPlaceId: 50000000000001 }
      - id: place_start
        kind: place
        inputs: { isStart: true }
        outputs: { placeId: 50000000000001 }
        dependsOn: [experience_singleton]
        appliedDependencies:
          experience_singleton: { universeId: 4000000001, startPlaceId: 50000000000001 }
```

- `StateBackend` trait: `load() -> Option<StateFile>`, `save(&StateFile)` (whole-file replace,
  used by `state upload`). Backends: local file (write to a temp file in the same directory, then
  rename) and S3-compatible.
- A run opens the state with `open_for_writing()`, which proves the backend is writable before
  anything is changed on Roblox (local: lock plus directory check; S3: conditional PUT of what was
  read, or a conditional create), and saves with `save_environment(env, resources)`, which
  re-reads the file and replaces only that environment. On S3 the write is conditional
  (`If-Match` / `If-None-Match: *`) and is re-merged and retried on 412, so parallel runs for
  different environments do not erase each other. An S3 404 means "no state yet" only with error
  code `NoSuchKey`.
- A failed checkpoint save stops the run. At the end the save is retried; if it still fails the
  complete state is written to `.neomantle-state.recovery.yml` and the command fails naming it.
- Local runs hold an OS advisory lock on `.neomantle-state.lock` for the life of the command; a
  second run on the same state file fails immediately (on Unix after a quarter-second grace,
  because a child process being started briefly holds a copy of a lock that was just released).
  The lock is never taken over, and the file may stay on disk between runs. S3 has no lock: two
  runs for the same environment are not detected.
- A newer `version` than the binary understands is an error telling the user to upgrade.
- Resources are stored sorted by id so diffs of a committed state file are stable.

## 8. CLI

```
neomantle deploy   [PROJECT] [-e ENV] [--allow-purchases] [--create-experience] [--dry-run]
                   [--restart | --no-restart]
neomantle plan     [PROJECT] [-e ENV] [--refresh] [--format text|json|yaml] [-o FILE]     (alias: diff)
neomantle destroy  [PROJECT] [-e ENV] [--yes]
neomantle import   [PROJECT] [-e ENV] --experience-id <ID> [--place <label>=<ID>]...
                   [--assume-files-current] [--force]
neomantle refresh  [PROJECT] [-e ENV]
neomantle outputs  [PROJECT] [-e ENV] [--format json|yaml|raw] [-o FILE]
neomantle codegen  [PROJECT] [-e ENV] [--format luau|json] [--dts] [--include SECTION]... [-o FILE]
neomantle doctor   [PROJECT] [-e ENV] [--check-cookie]   # credentials, scopes, what the config needs
neomantle restart  [PROJECT] [-e ENV] [--bleed-off-minutes N]
neomantle state    download|upload [PROJECT] [--key KEY] [--force]
neomantle schema                               # JSON schema of neomantle.yml
```

Global: `--env-file <path>` loads `KEY=VALUE` lines into the environment before anything else,
`-v/--verbose`, `--no-color`.

- Human-readable progress goes to **stderr**; machine output (`plan --format json`, `outputs`,
  `schema`) goes to **stdout**.
- `deploy` prints the plan and the auth summary, then applies. `--dry-run` stops after the plan.
  Missing credentials for a planned operation fail before anything is changed. Deletes count
  like everything else: a planned delete, or the delete half of a replace, that lacks the
  credential its delete needs (section 6.1) refuses the deploy.
- `deploy` never creates an experience by accident. A plan that creates or replaces the
  `experience` resource (which is what an empty or lost state plans) is refused, exit 1, nothing
  changed, unless `--create-experience` is given; the message says that this would create a new
  experience on Roblox, that an existing one is adopted with
  `neomantle import -e <env> --experience-id <id>`, and that `--create-experience` proceeds.
  `--dry-run` prints the same text as a warning after the plan and does not fail because of it;
  `plan` (text format) prints that warning too.
- `destroy` asks for confirmation unless `--yes`; without a TTY and without `--yes` it refuses.
- `import --force` on an environment that already has state keeps the existing entry of every
  desired resource that cannot be found on Roblox (assets, place files, icon, thumbnails) as long
  as the experience is the same universe, and lists what it kept and dropped.
- `state upload` / `download` refuse to overwrite a destination that differs unless `--force`.
- Ctrl-C during `deploy`, `destroy` or `refresh` is cooperative: the operation in flight finishes,
  state is saved, the rest is skipped, exit 130. A second Ctrl-C aborts immediately.
- Exit codes: 0 success (including "no environment for this branch"), 1 failure, 2 usage error,
  130 interrupted.
- `outputs` default shape groups by config section:

```json
{"experience":{"universeId":1,"startPlaceId":2},
 "places":{"start":{"placeId":2,"version":7}},
 "passes":{"vip":{"gamePassId":3,"iconAssetId":4}},
 "products":{"gems100":{"productId":5}},
 "badges":{}, "assets":{"marketing/logo.png":{"assetId":6}}, "notifications":{}}
```

  `--format raw` prints `{ "<resourceId>": { "kind": ..., "outputs": {...} } }`.

## 9. Conventions

- Rust 2021, `cargo fmt`, `cargo clippy --all-targets -- -D warnings` clean.
- Library crates use `thiserror` for their own error types and the `log` crate for logging; only
  the binary uses `anyhow` at the top level and installs a logger.
- Tests never touch the network. HTTP is tested with `wiremock` by pointing the client at a local
  base URL (every host is overridable, see `neomantle_api::Hosts`).
- `crates/neomantle/tests/lifecycle.rs` runs the built binary through whole deploys (adopt,
  create, change, fail and rerun, refresh, destroy) against a stateful fake Roblox
  (`tests/fake_roblox`) that checks credentials and scopes per endpoint and records every
  request. The binary reaches it through `NEOMANTLE_API_BASE_URL`, which is honoured only for a
  server on this machine; only together with that override, `NEOMANTLE_TEST_NO_DELAYS` sets
  every retry and polling delay to zero (the retries themselves still happen).
- No `unwrap`/`expect` on data that comes from Roblox, the config, or the filesystem.
- No `println!` in library crates.
