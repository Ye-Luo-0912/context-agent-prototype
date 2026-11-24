using FocusAgent.Client;

// Interop smoke for the real .NET client and Rust host work plane.
var endpoint = args.Length > 0 ? args[0] : AgentTransports.DefaultEndpoint();
IAgentTransport transport = OperatingSystem.IsWindows()
    ? new NamedPipeTransport(endpoint)
    : new UnixDomainSocketTransport(endpoint);
var stream = await transport.ConnectAsync(CancellationToken.None);
await using var connection = new AgentConnection(stream);
Console.WriteLine($"connected: {endpoint}");

var snapshot = await connection.SnapshotAsync();
Console.WriteLine($"snapshot: run_started={snapshot.RunStarted} watermark={snapshot.Watermark}");

var clientRequestId = ClientRequestIds.Next();
var receipt = await connection.SubmitWorkAsync(
    "interop smoke: verify the client host handshake", clientRequestId);
Console.WriteLine($"submit: {receipt.Disposition} task={receipt.TaskId}");

var after = await connection.SnapshotAsync();
Console.WriteLine($"snapshot after submit: focus={(after.Focus is null ? "none" : after.Focus.TaskId)} tasks={after.Tasks.Count}");

// Idempotent retry: the SAME client_request_id with the same goal must
// return the original admission, never a second task.
var retry = await connection.SubmitWorkAsync(
    "interop smoke: verify the client host handshake", clientRequestId);
Console.WriteLine($"idempotent retry: {retry.Disposition} task={retry.TaskId}");
if (retry.Disposition != WorkSubmitDisposition.AlreadyAccepted || retry.TaskId != receipt.TaskId)
{
    Console.Error.WriteLine(
        $"idempotent retry broke admission: got {retry.Disposition} task={retry.TaskId}, original task={receipt.TaskId}");
    return 1;
}

try
{
    var cancel = await connection.CancelCurrentTurnAsync();
    Console.WriteLine($"cancel: {cancel.Ack.Status}");
}
catch (AgentProtocolException error) when (error.IsTurnCommitInProgress)
{
    Console.WriteLine("cancel: CommitInProgress");
}

Console.WriteLine("interop smoke OK");
return 0;
