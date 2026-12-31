## [0.2.10] - 2026-12-31

### Fixed
- Linux GUI and packages failing on Debian 13 and Ubuntu 24.04
- Release checksums not matching the archives

## [0.2.9] - 2026-12-29

### Fixed
- Release packages missing for 0.2.8 (deb, rpm, AppImage, DMG)

## [0.2.8] - 2026-12-29

### Changed
- IOTA SDK 3.2, building from source requires Rust 1.90
- New multisigs only accept Ed25519 keys
- Mixed multisigs need every member's signature before submitting
- Lost or failed submissions show the digest and an unknown outcome
- Networks that need a newer jota say so
- Requests time out after 90 seconds

### Fixed
- Transaction history failing for smart accounts
- Sending or sweeping tokens held in several coins
- Signing with more than 15 coins
- Tokens and stakes beyond the first 20 missing
- Ledger: staking failed
- Ledger: token transfers and unstaking always needed blind signing
- Multisig proposals submitted again after a timeout
- Known vulnerabilities in TLS, SQLite and other dependencies

## [0.2.7] - 2026-06-25

### Changed
- Faucet now opens the captcha-gated testnet/devnet faucet page in your browser

### Fixed
- Transaction history failing after a testnet GraphQL schema change
- Wallets created before 0.2.6 failing to open

## [0.2.6] - 2026-04-02

### Changed
- Wallet file format now includes a version header and KDF parameters for forward compatibility
- Software wallets store and verify their derived address on open, detecting corruption or tampering
- Windows wallet files written with fsync for durability (matching Unix behavior)

### Fixed
- Plaintext HTTP blocked on mainnet regardless of `--insecure` flag
- Socket directory ownership verified before binding, permissions restricted to owner
- Seed phrase cleared from screen after user confirms it was written down
- Token metadata fetched in parallel instead of sequentially

## [0.2.5] - 2026-03-21

### Added
- Multi-signature support (CLI, REPL, GUI): weighted threshold scheme with up to 10 participants and mixed key schemes
- Shareable file formats for multisig coordination: `.jota-multisig` (address definition), `.jota-proposal` (unsigned transaction), `.jota-sig` (single signature)
- Interactive multisig create wizard, proposal signing with decoded transaction review, signature collection and on-chain submission
- Dry-run validation before submission; stale proposals detected automatically
- GUI: multisig address list, proposal dashboard, create wizard, context switching to send from multisig addresses

### Fixed
- CI: added GTK3 dev libraries to Linux build workflows (required by file dialog)

## [0.2.4] - 2026-03-01

### Fixed
- Hardened error handling across CLI, core, and GUI; added release profile optimizations
- Eliminated string slicing panics in GUI when displaying truncated addresses and digests

## [0.2.3] - 2026-02-21

### Added
- CI Workflow: Output .deb (Debian,Ubuntu) & .rpm (Fedora,Centos,...) packages

## [0.2.2] - 2026-02-20

### Added
- Address book: save, edit, and delete contacts (CLI + GUI)

## [0.2.1] - 2026-02-20

### Fixed
- CI Workflow

## [0.2.0] - 2026-02-19

### Changed
- Storage moved to XDG-compliant directories (`~/.local/share/jota/`)
- Socket moved to `$XDG_RUNTIME_DIR/jota/gui.sock`
- Settings GUI

## [0.1.11] - 2026-02-19

### Added
- Browser extension bridge for dApp integration (Wallet Standard)

## [0.1.10] - 2026-02-18

### Added
- Validator listing for staking

### Changed
- Switched to ICED tables for better formatting
- Improved currency and number formatting

## [0.1.9] - 2026-02-17

### Added
- Configurable synchronization
- IOTA logo on wallet GUI main screen

### Changed
- Default network set to mainnet; welcome screen selection is now sticky
- Improved wallet GUI welcome and staking screens

### Fixed
- Clippy warnings cleaned up

## [0.1.8] - 2026-02-15

### Changed
- Updated dependencies

## [0.1.7] - 2026-02-15

### Changed
- Deduplicated helpers across cache, network, commands, and GUI views
- Ledger implementation abstracted for better maintainability

### Fixed
- Ledger reconnection when device goes to standby or disconnects
- Session password updated in GUI after password change
- Token metadata fetched in parallel for non-IOTA tokens
- Memory safety hardened for key material and integer conversions

## [0.1.6] - 2026-02-14

### Added
- Ledger hardware wallet support
- Ledger message signing
- Short password warnings
- Typed error handling (`WalletError`)
- Atomic transaction cache sync with integration tests

### Changed
- Network name derived from client instead of stored in service

### Fixed
- Integer overflow prevention in cache operations

## [0.1.5] - 2026-02-12

### Added
- Early support for NFT's
- Early support for L1 (future USDT?)
- Message signing and verification

## [0.1.4] - 2026-02-11

### Added
- Multi-account support: derive multiple addresses from the same seed

### Fixed
- GUI: Copying to clipboard on Wayland

## [0.1.3] - 2026-02-10

### Changed
- GUI: Reuse network client across operations instead of creating one per request
- GUI: Cache theme object instead of allocating every frame
- GUI: Use existing derived key instead of re-deriving from mnemonic on wallet open
- Transaction deduplication uses HashSet for O(n) instead of O(n*m) linear scan

### Fixed
- GUI: Change Password now works after creating or recovering a wallet in the same session
- GUI: Expanded transaction detail resets on page navigation
- GUI: Account page no longer shows stale data after browsing history pages
- Transaction cache database now has restrictive file permissions (0o600/0o700) on Unix
- Faucet command now checks runtime network config, not just stored wallet config
- Removed unnecessary JSON deep clones in staking and token balance queries
- CLI no longer panics if `$HOME` is unset; returns an actionable error instead

## [0.1.2] - 2026-02-10

### Added
- `password` command to change wallet encryption password (CLI + GUI)
- Custom node URLs validated for HTTPS; `--insecure` flag to allow plain HTTP
- GUI: Transaction history pagination with cursor-based page navigation

### Changed
- Moved `validate_wallet_name` and `list_wallets` to core (shared by CLI and GUI)
- Extracted `sign_and_execute` helper — deduplicated transaction signing across 4 methods

### Fixed
- Transaction execution now errors on failure instead of showing "sent!" with a failure status
- Token balance display no longer truncates `u128` values to `u64`
- Sweep gas cost handled correctly for negative (rebate) values
- Library `expect()` panics replaced with `Result` propagation
- Atomic wallet file writes (write→fsync→rename) to prevent corruption on crash
- File permissions set atomically via `OpenOptions` on Unix
- GUI: secret fields (passwords, mnemonic) now zeroized from memory instead of just cleared
- GUI: wallet name validated against path traversal
- GUI: mnemonic recovery input masked on screen

## [0.1.1] - 2026-02-10

### Added
- Staking support: `stake`, `unstake`, and `stakes` commands
- `sweep_all` command to send entire balance minus gas
- `show_transfer` command to look up a transaction by digest
- `tokens` command to show all coin/token balances
- `status` command: shows current epoch, gas price, network, and node URL; accepts optional custom node
- GUI frontend (`jota-gui`) using iced

### Changed
- Transfer and stake now require confirmation before signing
- Transaction history sorted by epoch and lamport version (newest first)

### Fixed
- Wallet address no longer printed twice on creation/recovery
