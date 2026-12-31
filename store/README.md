# Microsoft Store package

This build targets Windows Desktop x64 (build 19041 or later). It uses the Orbit Switch product identity reserved in Microsoft Partner Center. The manifest contains public identity values. It contains no certificate or signing key.

Use the Windows development prerequisites in the [project README](../README.md), PowerShell, the Windows SDK with MakeAppx and the x64 MSVC Rust toolchain. Run from the project root with the standard Cargo target directory.

```powershell
npm ci
npm test
cargo test --manifest-path src-tauri/Cargo.toml --locked --features custom-protocol,microsoft-store -- --test-threads=1
.\store\build.ps1
```

The build uses the local Tauri CLI and locked Rust dependencies. It compiles with the `microsoft-store` feature so the Store handles updates. It copies only Orbit.exe, three generated icons, the GPL license and the manifest to a new layout. MakeAppx validates and unpacks the submission. The build checks every payload file against its original.

For app version `a.b.c`, the submission uses `(a+1).b.c.0`. The final digit is reserved for the Store. Upload the verified MSIX from `src-tauri/target/msstore` to the existing product in Partner Center. Microsoft signs the Store distribution. The portable release is built separately.

To run the isolated UI smoke test on the unpacked payload, use the path printed as **Verified payload** relative to `src-tauri/target` for `-Build`, with the `-MicrosoftStore` switch on `smoke.ps1`. This checks the app and its update channel. Also test installation and upgrades from the Store when the listing is available.
