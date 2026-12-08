fn main() {
    println!("cargo:rerun-if-changed=ui/chill.ico");
    println!("cargo:rerun-if-env-changed=CHILL_SITE_URL");
    println!("cargo:rerun-if-env-changed=CHILL_NO_ELEVATE");
    // Test builds (CHILL_NO_ELEVATE=1) run without a UAC prompt.
    let level = if std::env::var_os("CHILL_NO_ELEVATE").is_some() { "asInvoker" } else { "requireAdministrator" };
    let mut res = winresource::WindowsResource::new();
    res.set_icon("ui/chill.ico")
        .set("ProductName", "Chill for Zen")
        .set("FileDescription", "Chill Setup")
        .set("CompanyName", "Chill")
        .set("LegalCopyright", "MPL-2.0");
    // Ask for admin up front so Windows shows the UAC prompt once.
    let manifest = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
</requestedPrivileges></security></trustInfo>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
<dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
</windowsSettings></application>
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
</assembly>"#.replace("requireAdministrator", level);
    res.set_manifest(&manifest);
    if let Err(e) = res.compile() {
        println!("cargo:warning=no exe icon/manifest: {e}");
    }
}
