# neomantle

neomantle is an infrastructure-as-code tool for Roblox experiences. A YAML file describes an
experience (places, settings, icon, thumbnails, passes, products, badges, assets, configs,
secrets) and `neomantle deploy` makes Roblox match it. It records what it created in a state
file, so the next deploy only changes what differs.

It is a rewrite of [Mantle](https://github.com/blake-mealey/mantle) with a different transport.
Mantle drove Roblox's legacy web APIs with a `.ROBLOSECURITY` cookie. neomantle uses Open Cloud
with an API key for everything Open Cloud covers, and falls back to the cookie only for the
operations that have no API-key route:

- creating an experience;
- creating a place in an experience, or removing one;
- genre, avatar settings, paid access, Studio access to APIs, third-party sales and teleports;
- switching an experience between public and friends-only;
- a place's "allow copying" and server fill settings;
- asset aliases.

A config that uses none of these deploys without any cookie. The cookie is looked up only when
an operation actually needs it.

Two other differences matter when you come from Mantle: a setting you leave out of the config
is left alone on Roblox (Mantle wrote its own default), and before changing anything neomantle
tells you which API-key scopes the deploy needs and which of them are missing.

The design and the contracts between the crates are in [docs/DESIGN.md](docs/DESIGN.md).

## Install

Download the archive for your platform from the
[releases page](https://github.com/jisham318/neomantle/releases), unzip it and put `neomantle` on
your `PATH`. Archives are named `neomantle-<version>-<os>-<arch>.zip` for Linux, macOS and Windows.

Or build from source with Rust 1.89 or newer:

```sh
cargo install --git https://github.com/jisham318/neomantle neomantle
```

`git` must be on the `PATH` if you select environments by branch or use `tagCommit`.

## Quick start

### 1. Write `neomantle.yml`

```yaml
environments:
  - label: staging
    branches: [dev, "dev/*"]
    targetNamePrefix: environmentLabel   # "[STAGING] My Game"
    targetAccess: private
  - label: production
    branches: [main]
    targetAccess: public

target:
  experience:
    places:
      start:
        file: game.rbxlx
        configuration:
          name: My Game
          description: Made with neomantle
```

Paths are relative to the config file. The place labelled `start` is the experience's root
place and is required. Each environment is a separate experience on Roblox.

### 2. Create an API key

Create an API key in the Creator Hub and give it the scopes for the features your config uses.
Restrict the key to your experiences (and, for assets, your group) as you see fit.

| Config | Scopes | Cookie also works |
|---|---|---|
| `places.<label>.file` (publishing) | `universe-places:write` | no |
| place `name`, `description`, `maxPlayerCount` | `universe.place:write` | no |
| `playableDevices`, `privateServers`, `spatialVoice`, `socialLinks` | `universe:write` | no |
| `playability` / `targetAccess` (activate, deactivate) | `legacy-universe:manage` | yes |
| `icon`, `thumbnails` | `asset:read`, `asset:write` | yes |
| `assets` | `asset:read`, `asset:write` | no |
| `passes` | `game-pass:read`, `game-pass:write` | yes |
| `products` | `developer-product:read`, `developer-product:write` | yes |
| `badges` | `legacy-universe.badge:manage-and-spend-robux` (create), `legacy-universe.badge:write` (update), `legacy-badge:manage` (icon) | yes |
| `notifications` | `universe.notification-string:read`, `universe.notification-string:write` | yes |
| `configs` | `universe:read`, `universe:write` | no |
| `secrets` | `universe.secret:read`, `universe.secret:write` | no |
| `restartServers`, `neomantle restart` | `universe:write` | no |
| letting the experience use an uploaded asset | `asset-permissions:write` | yes |

Put the key in the environment:

```sh
export NEOMANTLE_API_KEY=...
```

or in a file that you pass with `--env-file` (keep that file out of git).

The first deploy of a new environment creates an experience, which needs the cookie: set
`ROBLOSECURITY`, or be logged in to Roblox Studio on the same machine. To avoid the cookie
entirely, create the experience yourself and adopt it with `neomantle import` (step 4).
Because creating an experience is not something to do by accident, that first deploy also has
to be told to: `neomantle deploy --create-experience` (step 5).

### 3. Check the setup

```sh
neomantle doctor -e staging
```

`doctor` changes nothing. It prints the key's name, the user it acts as and its scopes, whether
a cookie is set, and for every kind of resource in the config (and for everything the next
deploy would delete) what it needs and whether a credential you have can do it. It exits with 1
when a credential that is set does not work or the next deploy would be refused for lack of one.

### 4. Adopt an existing experience (optional)

```sh
neomantle import -e production --experience-id <universe id> --place lobby=<place id>
neomantle plan -e production
```

`import` looks up the resources of the config on Roblox and writes what it finds to the state,
without changing anything on Roblox. The experience and its start place are found by the
experience id; give the id of every other place with `--place <label>=<id>`. Resources it does
not find are created by the next deploy, and `plan` shows what that deploy would change.
Because absent settings are left alone, an import followed by a deploy does not reset anything
you have not written down.

Roblox cannot tell which local file a remote one came from. Place files, the icon, thumbnails
and assets are therefore not imported: the first deploy publishes and uploads them. The icons
of passes, products and badges are uploaded again as well, unless you pass
`--assume-files-current` to record the local files as current. `--force` is required to import
into an environment that already has state. When that state is of the same experience, a forced
import keeps the old entry of every resource of the config that it did not find (so assets are
not uploaded again under new ids and places are not republished), drops the entries of
resources the config no longer has, and lists both; when it is of another experience,
everything is replaced.

### 5. Deploy

```sh
neomantle plan -e staging      # what would change, and which credentials it needs
neomantle deploy -e staging
```

For an environment that has no experience yet (you did not import one in step 4), the first
deploy creates one and must say so:

```sh
neomantle deploy -e staging --create-experience
```

Without that flag a deploy that would create a new experience is refused before anything is
changed. That is what stops a forgotten `neomantle import`, or a state file that CI lost, from
quietly creating a second experience next to the one you meant; `plan` and `deploy --dry-run`
warn about it. Later deploys do not need the flag.

Without `-e`, the environment is the first one whose `branches` match the current git branch.
If none matches, the command says so and exits successfully, so the same CI job can run on
every branch.

`deploy` prints the plan and a credential summary, and refuses to start if a planned create,
update or delete has no usable credential. State is saved after every resource, so a failed
deploy can be fixed and rerun. Anything that costs Robux fails unless `--allow-purchases` is
given.

## Commands

```
neomantle deploy   [PROJECT] [-e ENV] [--only SECTION]... [--allow-purchases] [--create-experience]
                   [--dry-run] [--restart | --no-restart]
neomantle plan     [PROJECT] [-e ENV] [--only SECTION]... [--refresh] [--format text|json|yaml]
                   [-o FILE]
neomantle destroy  [PROJECT] [-e ENV] [--yes]
neomantle import   [PROJECT] [-e ENV] --experience-id <ID> [--place <label>=<ID>]...
                   [--assume-files-current] [--force]
neomantle refresh  [PROJECT] [-e ENV]
neomantle outputs  [PROJECT] [-e ENV] [--format json|yaml|raw] [-o FILE]
neomantle codegen  [PROJECT] [-e ENV] [--format luau|json] [--dts] [--include SECTION]... [-o FILE]
neomantle doctor   [PROJECT] [-e ENV] [--check-cookie]
neomantle restart  [PROJECT] [-e ENV] [--bleed-off-minutes N]
neomantle state    download|upload [PROJECT] [--key KEY] [--force]
neomantle schema
```

`PROJECT` is a directory or a config file; the default is the current directory.

| Command | What it does |
|---|---|
| `deploy` | Applies the plan. `--only <SECTION>...` (repeatable or comma-separated: `experience`, `places`, `passes`, `products`, `badges`, `assets`, `notifications`, `configs`, `secrets`) scopes the deploy to those resource sections, leaving other resources in state untouched and skipping file checks for unrelated sections (so e.g. `neomantle deploy -e production --only products,passes` works without building `.rbxl` place files). `--create-experience` allows it to create a brand-new experience, which it otherwise refuses to do (an existing experience is adopted with `import`). `--dry-run` stops after the plan and the credential check (exit 1 if the deploy would be refused for lack of a credential; a new experience it would create is only warned about). After a fully successful deploy it restarts servers as `restartServers` says (`--restart` and `--no-restart` override that); a deploy whose restart could not be done for lack of a credential is refused up front. With `tagCommit: true` it tags the commit `<place label>-v<version>` for every place it published and pushes those tags; a git failure there is a warning, not a failed deploy. |
| `plan` (alias `diff`) | Shows what a deploy would change, and warns when that deploy would create a new experience. Accepts `--only <SECTION>...` to scope the plan to specific resource sections. Changes nothing and needs no credentials. `--refresh` first re-reads the deployed resources from Roblox, in memory only. `--format json` or `yaml` prints the plan and the credential check of each action to stdout. |
| `destroy` | Deletes what can be deleted and retires the rest: passes and products are taken off sale, badges disabled, the experience deactivated (when a credential allows it; otherwise it is left as it is). Roblox cannot delete an experience. Asks for confirmation; without a terminal it needs `--yes`. |
| `import` | Adopts an existing experience into the state. See the quick start. |
| `refresh` | Re-reads the resources in the state from Roblox and saves what differs, so the next plan shows changes made outside neomantle. |
| `outputs` | Prints the ids of the deployed resources from the state (below). |
| `codegen` | Generates Luau (with optional `.d.ts` for roblox-ts) or JSON files mapping resource labels to their Roblox IDs from the state. Also runs automatically after `deploy` and `import` when `codegen` is configured in `neomantle.yml`. |
| `doctor` | Checks credentials against what the config needs. `--check-cookie` also looks for a Roblox Studio login when no cookie is set. |
| `restart` | Restarts the experience's servers now. `closeAllVersions` and `bleedOffMinutes` come from the config's `restartServers`; `--bleed-off-minutes` overrides the latter. |
| `state download`, `state upload` | With remote state: copies the whole state file from the bucket to the project directory, or back. Both print the number of resources each side has per environment, and refuse to overwrite a destination that holds a different state unless `--force` is given (an upload of an old local file would otherwise roll every environment back). |
| `schema` | Prints the JSON schema of the config file. |

Global options: `--env-file <PATH>` loads `KEY=VALUE` lines into the environment (repeatable;
later files win over earlier ones, and a variable that already has a value is never overridden;
one that is set but empty counts as not set),
`-v` prints debug output including each HTTP request (never credentials), `--no-color` turns
colour off (as does `NO_COLOR`).

Progress and messages go to stderr. Machine output (`outputs`, `schema`, `plan --format
json|yaml`) goes to stdout. Exit codes: 0 success, including "no environment matches this
branch"; 1 failure; 2 usage error; 130 interrupted.

Ctrl-C during `deploy`, `destroy` or `refresh` finishes the operation in flight, saves the
state, lists what was skipped and exits with 130; a second Ctrl-C aborts at once, and the
operation it cuts off may then be missing from the state.

### Outputs

```sh
neomantle outputs -e production
```

```json
{
  "experience": { "universeId": 1, "startPlaceId": 2 },
  "places": { "start": { "placeId": 2, "version": 7 } },
  "passes": { "vip": { "gamePassId": 3, "iconAssetId": 4 } },
  "products": { "gems100": { "productId": 5 } },
  "badges": {},
  "assets": { "marketing/logo.png": { "assetId": 6 } },
  "notifications": {}
}
```

A `config` entry with the config version is added when the project has `configs`. `--format
raw` prints `{ "<resource id>": { "kind": ..., "outputs": ... } }` for every resource in the
state.

### Codegen

Generate flat label-to-Roblox-ID modules (for `products`, `passes`, `badges`, `places`, `assets`,
`notifications`, and `experience`) in Luau, Luau + `.d.ts` (for roblox-ts), or JSON:

```sh
neomantle codegen -e production                                   # Luau to stdout
neomantle codegen -e production -o src/shared/ids.luau --dts      # writes ids.luau and ids.d.ts
neomantle codegen -e production --format json --include products  # products only, as JSON
```

Or configure `codegen` in `neomantle.yml` so files are regenerated automatically after every
`deploy` and `import` (and on demand with `neomantle codegen`):

```yaml
target:
  experience:
    codegen:
      - path: src/shared/ids.luau
        dts: true
      - path: generated/ids.json
        include: [products, passes]
```

## Config reference

`neomantle schema` prints the JSON schema, with a description of every key. To get completion
and validation in editors that use the YAML language server:

```sh
neomantle schema > neomantle.schema.json
```

```yaml
# yaml-language-server: $schema=./neomantle.schema.json
```

[examples/getting-started](examples/getting-started) is the smallest useful project and
[examples/full](examples/full) uses every feature. In brief:

```yaml
auth:                                # optional
  apiKeyEnv: PUBLISH_KEY             # variable holding the API key
  cookieEnv: ROBLOSECURITY           # variable holding the cookie
owner: personal                      # personal | { group: <id> }
payments: owner                      # owner | personal | group
state: local                         # local | { localKey: <name> } | { remote: { region, bucket, key, endpoint? } }

environments:
  - label: staging                   # required, unique
    branches: [dev, "dev/*"]         # git branch globs
    tagCommit: false
    targetNamePrefix: environmentLabel   # environmentLabel | { custom: "..." }
    targetAccess: private            # public | private | friends
    targetOverrides: { ... }         # an experience block, merged over target.experience

target:
  experience:
    configuration: { ... }           # genre, playableDevices, playability, paidAccess,
                                     # privateServers, avatar settings, ...
    places:
      start:
        file: game.rbxlx
        versionType: published       # published | saved
        configuration: { name, description, maxPlayerCount, allowCopying, serverFill }
    icon: marketing/icon.png
    thumbnails: [marketing/thumb1.png, { file: marketing/thumb2.png, altText: "..." }]
    socialLinks: [{ title: Discord, url: "https://discord.gg/..." }]
    products: { gems100: { name: 100 Gems, price: 99, icon: marketing/gems.png } }
    passes: { vip: { name: VIP, price: 499, icon: marketing/vip.png } }
    badges: { welcome: { name: Welcome, icon: marketing/badge.png } }
    assets: ["assets/*", { file: marketing/logo.png, name: logo, alias: true }]
    spatialVoice: { enabled: true }
    notifications: { invite: { name: Invite, content: "..." } }
    configs: { mode: managed, file: config/live.json, entries: { ... } }
    secrets: { MATCHMAKER_TOKEN: { env: MATCHMAKER_TOKEN, domain: "*.example.com" } }
    restartServers: { when: placeFileChanged, bleedOffMinutes: 5 }   # never | placeFileChanged | always
    codegen: [{ path: src/shared/ids.luau, dts: true }]              # luau (+ optional .d.ts) or json
```

Unknown keys are errors. The config file is looked for as `neomantle.yml`, `neomantle.yaml`,
`mantle.yml`, `mantle.yaml`, in that order.

### Credentials

| Credential | Where it is looked for |
|---|---|
| API key | the variable named by `auth.apiKeyEnv` if that is set; otherwise `NEOMANTLE_API_KEY`, `ROBLOX_API_KEY`, `MANTLE_OPEN_CLOUD_API_KEY`, in that order |
| Cookie | the variable named by `auth.cookieEnv`, otherwise `ROBLOSECURITY`; if that is empty and an operation needs a cookie, the Roblox Studio login on this machine |

Neither value is printed or written to the state. Secret values are read from environment
variables at deploy time; the state stores only their hashes.

## State

The state records the ids of what was deployed, per environment. Without it neomantle would
create everything again, so it has to survive between deploys.

- `state: local` (the default) keeps `.neomantle-state.yml` next to the config. Commit it to
  git. `state: { localKey: name }` names the file `name.neomantle-state.yml`.
- `state: { remote: { region, bucket, key } }` keeps it as the object
  `<key>.neomantle-state.yml` in an S3 bucket. With `endpoint` it works with any S3-compatible
  store. For Cloudflare R2:

  ```yaml
  state:
    remote:
      region: auto
      bucket: my-states
      key: my-game
      endpoint: https://<account id>.r2.cloudflarestorage.com
  ```

  Credentials come from `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and, if set,
  `AWS_SESSION_TOKEN`.

A local state file is locked while a command that changes it runs (an operating-system lock on
`.neomantle-state.lock`, which stays on disk between runs: keep it out of git). A second such
command for the same file, whichever environment it is for, is refused at once; the lock goes
away with the process that holds it, so there is never one to clean up. Remote state has no
lock. Every save reads the state again and replaces only its own environment, so runs for
different environments can share a remote state and run in parallel; two runs for the same
environment at once are not detected, so do not start them.

If a save fails, the run stops before changing anything else, and if the last attempt fails too
the state is written to a recovery file (`.neomantle-state.recovery.yml`) instead; the error
names the file and the command exits with 1. Restore it before the next run: for local state,
copy it over the state file; for remote state, copy it to `.neomantle-state.yml` in the project
directory and run `neomantle state upload --force`.

If the state is lost, `neomantle import` rebuilds it from Roblox. Until then a deploy is
refused rather than creating a second experience (see `--create-experience`).

## Migrating from Mantle

neomantle reads a `mantle.yml` as it is (with a note that it is in compatibility mode), so most
projects need no config changes to start. It does not read `.mantle-state.yml`. To move a
project over:

1. Run `neomantle doctor -e <env>` and give the API key the scopes it lists.
2. Run `neomantle import -e <env> --experience-id <universe id>`, with `--place <label>=<id>`
   for each place other than `start`. The ids are in `mantle outputs`.
3. Run `neomantle plan -e <env>` and read it before the first deploy.

What behaves differently:

- **Absent settings are left alone.** Mantle wrote its default for every setting missing from
  the config. If you relied on that (for example on `playableDevices` defaulting to computer,
  phone and tablet), write the value down.
- **A place without a `name` keeps its name.** Mantle named it "Untitled Game".
- **Devices, private servers, voice chat and social links** are one Open Cloud update instead
  of separate cookie calls. Roblox allows one social link per site through this route; two
  links to the same site are a config error.
- **Thumbnails** are one ordered list. An entry may be `{ file, altText }`.
- **Product and badge icons** belong to the product or badge instead of being resources of
  their own. A pass's `icon` is optional.
- **Asset aliases are opt-in.** Mantle created an alias for every asset, which needs the
  cookie. neomantle creates one only for assets with `alias: true`; for the others, take the
  asset id from `neomantle outputs`.
- **More asset types.** Besides images and audio: models (`.fbx`, `.gltf`, `.glb`, `.rbxm`,
  `.rbxmx`) and video (`.mp4`, `.mov`).
- **New keys:** `places.<label>.versionType` (`published` or `saved`), `configs`, `secrets`,
  `restartServers`, `auth`, and `endpoint` for remote state on any S3-compatible store.
- **Commands:** `mantle diff` is `neomantle plan` (`diff` still works). `import` takes
  `--experience-id` instead of `--target-id`. `destroy` asks for confirmation. `outputs` groups
  ids by config section; `--format raw` lists them by resource id.
- **`.env` is not loaded automatically.** Pass `--env-file .env`.

## CI

Give the job the API key as a secret and name the environment explicitly. This example assumes
remote state; with `state: local` the job would also have to commit the changed state file.

```yaml
name: Deploy
on:
  push:
    branches: [main]

jobs:
  deploy:
    runs-on: ubuntu-latest
    permissions:
      contents: write          # only needed for tagCommit, which pushes tags
    env:
      NEOMANTLE_API_KEY: ${{ secrets.ROBLOX_API_KEY }}
      AWS_ACCESS_KEY_ID: ${{ secrets.STATE_ACCESS_KEY_ID }}
      AWS_SECRET_ACCESS_KEY: ${{ secrets.STATE_SECRET_ACCESS_KEY }}
    steps:
      - uses: actions/checkout@v4
      - name: Install neomantle
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          gh release download v0.1.0 --repo jisham318/neomantle --pattern '*-linux-x86_64.zip'
          unzip neomantle-*.zip -d "$HOME/.local/bin"
          echo "$HOME/.local/bin" >> "$GITHUB_PATH"
      - run: neomantle doctor -e production
      - run: neomantle deploy -e production
```

Add `ROBLOSECURITY` from a secret only if the config uses one of the cookie-only features
listed at the top. Leave `--create-experience` out of CI: create or import the experience once
by hand, and a job that ever loses its state then fails instead of creating a new experience.
`neomantle plan -e production --format json` in a pull-request job gives
reviewers the changes a merge would deploy.

## License

MIT. See [LICENSE](LICENSE).
