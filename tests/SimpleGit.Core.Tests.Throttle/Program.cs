using System.Diagnostics;

// simplegit-throttle <in|out> <bytes per chunk> <pause ms> -- <command> [args...]
// Runs <command> and relays its standard streams, slowing one direction down: "out" throttles the command's
// output (a slow upload-pack for fetch tests), "in" throttles what is written to it (a slow receive-pack for push
// tests). Standard error is inherited. Used only by SimpleGit.Core.Tests.
if (args.Length < 5 || args[3] != "--")
{
    Console.Error.WriteLine("usage: simplegit-throttle <in|out> <bytes> <pause ms> -- <command> [args...]");
    return 2;
}
var throttleOutput = args[0] == "out";
var chunk = int.Parse(args[1]);
var pause = TimeSpan.FromMilliseconds(int.Parse(args[2]));
var info = new ProcessStartInfo(args[4]) { UseShellExecute = false, RedirectStandardInput = true, RedirectStandardOutput = true };
foreach (var argument in args.Skip(5))
    info.ArgumentList.Add(argument);
using var child = Process.Start(info)!;
var ourInput = Console.OpenStandardInput();
var ourOutput = Console.OpenStandardOutput();

async Task Relay(Stream from, Stream to, bool slow, bool closeTarget)
{
    var buffer = new byte[slow ? chunk : 65536];
    try
    {
        int read;
        while ((read = await from.ReadAsync(buffer)) > 0)
        {
            await to.WriteAsync(buffer.AsMemory(0, read));
            await to.FlushAsync();
            if (slow)
                await Task.Delay(pause);
        }
    }
    catch (IOException) { }
    if (closeTarget)
        to.Dispose();
}

var input = Relay(ourInput, child.StandardInput.BaseStream, !throttleOutput, closeTarget: true);
var output = Relay(child.StandardOutput.BaseStream, ourOutput, throttleOutput, closeTarget: false);
await output;
await child.WaitForExitAsync();
return child.ExitCode;
