# Agentio name ordering

The CLI and session worker share the same root collator for display names.
Bun uses ICU's Unihan ordering, so 丗 sorts before 世. ICU4X's default
implicit Han weights reverse that pair.

The embedded data comes from Unicode ICU release 79.1 under the
[Unicode license](LICENSE-UNICODE). Builds and runtime use the checked-in
file. Only regeneration requires downloading ICU export data.

In a disposable Rust Docker container, from this directory, run

```sh
cargo run --locked --manifest-path generate/Cargo.toml
sha256sum unihan.postcard
```

The current SHA-256 is
`45198ce9279e5f29f6c3253ea3eb76abc23d645995d2c019055ff1a2558c363f`.
When updating ICU, check the profile listings and WhatsApp history
comparisons against the pinned Bun source.
