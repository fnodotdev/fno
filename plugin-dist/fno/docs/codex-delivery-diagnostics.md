# Codex delivery diagnostics

A mail receipt describes delivery evidence. A durable queue receipt alone does not prove that the recipient received a live turn.

`permission-denied` means the client process lacks access to the Codex daemon control socket. Run `fno agent session resume <name>` from a shell with access to that socket. A sandbox denial does not prove that the daemon is down. Do not restart a shared daemon to repair a client permission denial.

`mail-receipt spawn failed` means the receipt renderer child did not start. The preceding error names the executable and the operating system cause. Check that executable and its permissions.

`mail-receipt timed out after 10s` means the child started but did not finish within the receipt budget. Run `fno agent internal mail receipt --help` from the same shell to check the renderer. A renderer failure alone does not prove that the durable mail write failed. Inspect the queued message before a retry to avoid duplicate delivery.
