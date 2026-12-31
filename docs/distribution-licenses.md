# Licenses in the packaged application

The project is MIT-licensed. Its [LICENSE](../LICENSE) applies to the project's own code, not to third-party packages. Keep license/copyright notices when redistributing the code or binary ([MIT](https://opensource.org/license/mit)); the Apache 2.0 terms also require relevant NOTICE attributions when the upstream distribution contains them ([section 4](https://www.apache.org/licenses/LICENSE-2.0)).

Each Docker image includes readable documentation under `/usr/share/doc/property-management/`:

- `LICENSE`: the unchanged project license.
- `rust-packages.tsv`: the name, version, declared license expression, locked registry checksum and copied-file count of each registry package reported by Cargo's **actual release build**, including cached builds. This is intentionally conservative: host-side build and proc-macro dependencies that participated in compilation may be listed even if not linked.
- `rust-crates/<name>-<version>/`: original upstream license and notice files, including nested native-code notices, declared `license-file`, attribution/author/README documents and original files with recognized inline copyright or license headers. Text is not rewritten or merged across different copyright holders. Both offered texts are kept when a crate ships dual-license choices.
- `rust-toolchain/`: shipped Rust distribution license documents and the official standard-library-specific `COPYRIGHT-library.html`. The [Rust project explains](https://github.com/rust-lang/rust/blob/1.101.0/COPYRIGHT) that the other, much larger `COPYRIGHT.html` describes the whole compiler toolchain, which is not distributed in this image.
- `SHA256SUMS`: content checksums for the above files.

The generator uses the pinned Rust toolchain's [Cargo artifact JSON](https://doc.rust-lang.org/cargo/reference/external-tools.html#artifact-messages), the existing `Cargo.lock` and Python's standard library. It reads the local registry sources used by Cargo, verifies each cached crate archive against its Cargo.lock checksum and compares each selected original text and normalized manifest byte-for-byte to that archive, without querying license catalogs, fetching upstream source from unrelated URLs or substituting generic texts. An unknown dependency source, missing declaration or missing license file fails the image build. The existing cargo-deny check separately evaluates allowed SPDX expressions. The [cargo-about output](https://embarkstudios.github.io/cargo-about/cli/generate/output.html) is organized by resolved license text and used-by crates; that alone would not ensure original per-package NOTICE and inline attribution preservation, so no additional plugin is needed.

Debian base-image packages, installed CA certificates and the runtime curl readiness probe retain their respective notices under `/usr/share/doc/`; do not strip these. Browser tooling is test-only and is not included in the shipped image.

To verify a local image run:

```sh
docker build -t property-management:ci .
bash tests/integration/image-licenses.sh property-management:ci
```

The packaged integration suite runs the same check on the exact CI image artifact it loads, with the final container as the unprivileged user and with no network. This tests exact per-package file counts, complete manifest coverage, every recorded checksum, a nonempty dependency inventory and representative Debian copyright files. It also deletes one license and truncates the manifest on a temporary copy in the disposable container and requires both checks to fail. It is not a legal certification. The generator's name/header matching is deliberately conservative, not a formal determination that every upstream attribution or redistribution term has been identified. For a public binary release, verify any new or unusual dependency's actual terms and any additional applicable redistribution duties; Debian's own obligations are distinct from those of statically linked Rust code. Do not copy licenses from a guessed copyright owner or silently suppress missing evidence.
