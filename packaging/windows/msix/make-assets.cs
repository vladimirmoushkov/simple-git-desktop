// Draws the MSIX visual assets in packaging/windows/msix/Assets from the approved icon (design/icon/README.md).
//
//   dotnet run packaging/windows/msix/make-assets.cs            # from the repository root; rewrites Assets/
//   dotnet run packaging/windows/msix/make-assets.cs -- --check # compares instead of writing; exit 1 on a difference
//
// - Square44x44Logo.targetsize-N.png and its _altform-unplated twin: the N px frame of
//   src/SimpleGit.Desktop/Assets/SimpleGitDesktop.ico, byte for byte, so the taskbar and Start show the exe's icon.
// - Every other asset is rendered from the SVG master of the size band its icon falls in (initials up to 24 px,
//   compact graph up to 55 px, full graph from 56 px) on a transparent canvas. The bands of design/icon/README.md
//   leave 25-27 and 49-63 px open; no asset here is in the first gap, and the second is split at its middle.
// - Tiles (Square150x150Logo, Wide310x150Logo) hold the icon at two thirds of the tile height, centred; the tile's
//   own background stays transparent (the manifest's BackgroundColor), because the icon brings its own.
//
// The same inputs give the same files: Svg.Skia and SkiaSharp are pinned below, and PNG encoding has no timestamps.
#:package Svg.Skia@5.2.5

using SkiaSharp;
using Svg.Skia;
using System.Xml.Linq;

var check = args.Contains("--check");
var root = FindRepositoryRoot(Directory.GetCurrentDirectory());
var output = Path.Combine(root, "packaging", "windows", "msix", "Assets");
var ico = Path.Combine(root, "src", "SimpleGit.Desktop", "Assets", "SimpleGitDesktop.ico");
var icon = Path.Combine(root, "design", "icon");

int[] targetSizes = [16, 20, 24, 32, 40, 48, 64, 96, 256];
(string Suffix, double Factor)[] scales = [("100", 1.0), ("125", 1.25), ("150", 1.5), ("200", 2.0), ("400", 4.0)];
const double TileIcon = 2.0 / 3.0;

var files = new SortedDictionary<string, byte[]>(StringComparer.Ordinal);
var frames = IcoFrames(ico);
foreach (var size in targetSizes)
{
    var frame = frames.TryGetValue(size, out var bytes) ? bytes : throw new InvalidOperationException($"{ico} has no {size} px PNG frame");
    files[$"Square44x44Logo.targetsize-{size}.png"] = frame;
    files[$"Square44x44Logo.targetsize-{size}_altform-unplated.png"] = frame;
}
foreach (var (suffix, factor) in scales)
{
    var square44 = Round(44 * factor);
    files[$"Square44x44Logo.scale-{suffix}.png"] = Render(square44, square44, square44);
    var store = Round(50 * factor);
    files[$"StoreLogo.scale-{suffix}.png"] = Render(store, store, store);
    var tile = Round(150 * factor);
    var tileIcon = Round(tile * TileIcon);
    files[$"Square150x150Logo.scale-{suffix}.png"] = Render(tile, tile, tileIcon);
    files[$"Wide310x150Logo.scale-{suffix}.png"] = Render(Round(310 * factor), tile, tileIcon);
}

var differences = 0;
if (!check)
    Directory.CreateDirectory(output);
foreach (var (name, bytes) in files)
{
    var path = Path.Combine(output, name);
    var same = File.Exists(path) && File.ReadAllBytes(path).AsSpan().SequenceEqual(bytes);
    if (check)
    {
        if (!same) { Console.WriteLine($"differs: {name}"); differences++; }
        continue;
    }
    if (!same)
        File.WriteAllBytes(path, bytes);
    Console.WriteLine($"{(same ? "same   " : "written")} {name}");
}
foreach (var stray in Directory.Exists(output) ? Directory.GetFiles(output) : [])
{
    if (files.ContainsKey(Path.GetFileName(stray)))
        continue;
    if (check) { Console.WriteLine($"extra: {Path.GetFileName(stray)}"); differences++; }
    else { File.Delete(stray); Console.WriteLine($"removed {Path.GetFileName(stray)}"); }
}
Console.WriteLine(check ? $"{files.Count} assets, {differences} difference(s)" : $"{files.Count} assets in {output}");
return differences == 0 ? 0 : 1;

static int Round(double value) => (int)Math.Round(value, MidpointRounding.AwayFromZero);

// The master for an icon drawn at `size` px (design/icon/README.md).
string Master(int size) => Path.Combine(icon, size switch
{
    <= 16 => "SimpleGitDesktop-small-16.svg",
    <= 24 => "SimpleGitDesktop-small.svg",
    <= 55 => "SimpleGitDesktop-medium.svg",
    _ => "SimpleGitDesktop-large.svg",
});

// A width x height transparent PNG with the icon, iconSize px square, centred.
byte[] Render(int width, int height, int iconSize)
{
    var master = Master(iconSize);
    var viewBox = XDocument.Load(master).Root!.Attribute("viewBox")!.Value
        .Split([' ', ','], StringSplitOptions.RemoveEmptyEntries).Select(double.Parse).ToArray();
    using var svg = new SKSvg();
    var picture = svg.Load(master) ?? throw new InvalidOperationException($"{master} could not be loaded");
    using var surface = SKSurface.Create(new SKImageInfo(width, height, SKColorType.Rgba8888, SKAlphaType.Premul))
                        ?? throw new InvalidOperationException("no raster surface");
    var canvas = surface.Canvas;
    canvas.Clear(SKColors.Transparent);
    canvas.Translate((width - iconSize) / 2f, (height - iconSize) / 2f);
    canvas.Scale((float)(iconSize / viewBox[2]), (float)(iconSize / viewBox[3]));
    canvas.Translate((float)-viewBox[0], (float)-viewBox[1]);
    canvas.DrawPicture(picture);
    canvas.Flush();
    using var image = surface.Snapshot();
    using var data = image.Encode(SKEncodedImageFormat.Png, 100);
    return data.ToArray();
}

// PNG frames of a .ico by pixel size (a 0 in the directory means 256).
static Dictionary<int, byte[]> IcoFrames(string path)
{
    var bytes = File.ReadAllBytes(path);
    var result = new Dictionary<int, byte[]>();
    for (var index = 0; index < BitConverter.ToUInt16(bytes, 4); index++)
    {
        var entry = 6 + 16 * index;
        var size = bytes[entry] == 0 ? 256 : bytes[entry];
        var length = (int)BitConverter.ToUInt32(bytes, entry + 8);
        var start = (int)BitConverter.ToUInt32(bytes, entry + 12);
        if (bytes[start] == 0x89 && bytes[start + 1] == (byte)'P')
            result[size] = bytes.AsSpan(start, length).ToArray();
    }
    return result;
}

static string FindRepositoryRoot(string start)
{
    for (var directory = new DirectoryInfo(start); directory != null; directory = directory.Parent)
        if (File.Exists(Path.Combine(directory.FullName, "SimpleGit.sln")))
            return directory.FullName;
    throw new InvalidOperationException("Run this from inside the repository.");
}
