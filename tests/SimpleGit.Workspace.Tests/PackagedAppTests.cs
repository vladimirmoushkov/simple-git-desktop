using System.Xml.Linq;
using SimpleGit.Workspace.Platform;

namespace SimpleGit.Workspace.Tests;

/// <summary>The Microsoft Store edition: package identity at run time, and the package manifest's fixed values.</summary>
public sealed class PackagedAppTests
{
    [Fact]
    public void A_process_without_package_identity_is_not_packaged()
    {
        // The test host runs from bin/, never from an MSIX package.
        Assert.False(PackagedApp.IsPackaged);
        Assert.Null(PackagedApp.FullName);
    }

    [Fact]
    public void The_store_manifest_keeps_the_partner_center_identity_and_only_full_trust()
    {
        var root = AppContext.BaseDirectory;
        while (root != null && !File.Exists(Path.Combine(root, "SimpleGit.sln")))
            root = Path.GetDirectoryName(root);
        Assert.NotNull(root);
        var manifest = XDocument.Load(Path.Combine(root, "packaging", "windows", "msix", "AppxManifest.xml"));
        XNamespace foundation = "http://schemas.microsoft.com/appx/manifest/foundation/windows10";
        XNamespace restricted = "http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities";
        var package = manifest.Root!;

        // Partner Center's values for product 9P031ZHR6D4R; the Store rejects a package whose identity differs.
        var identity = package.Element(foundation + "Identity")!;
        Assert.Equal("VladimirMoushkov.SimpleGitDesktop", (string?)identity.Attribute("Name"));
        Assert.Equal("CN=BFF2600A-C6FB-4F41-AD04-E5641B8CC5D9", (string?)identity.Attribute("Publisher"));
        Assert.Equal("{{VERSION}}", (string?)identity.Attribute("Version"));
        Assert.Equal("x64", (string?)identity.Attribute("ProcessorArchitecture"));
        Assert.Equal("Vladimir Moushkov", package.Element(foundation + "Properties")!.Element(foundation + "PublisherDisplayName")!.Value);

        var application = Assert.Single(package.Element(foundation + "Applications")!.Elements(foundation + "Application"));
        Assert.Equal("SimpleGitDesktop", (string?)application.Attribute("Id")); // part of every pinned tile: never change it
        Assert.Equal("SimpleGitDesktop.exe", (string?)application.Attribute("Executable"));
        Assert.Equal("Windows.FullTrustApplication", (string?)application.Attribute("EntryPoint"));

        var capability = Assert.Single(package.Element(foundation + "Capabilities")!.Elements());
        Assert.Equal(restricted + "Capability", capability.Name);
        Assert.Equal("runFullTrust", (string?)capability.Attribute("Name"));
    }
}
