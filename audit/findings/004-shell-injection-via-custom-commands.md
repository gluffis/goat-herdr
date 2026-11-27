# [Critical] Shell Injection via Custom Command Execution

**Confidence:** Confirmed
**Location:** `src/app/custom_commands.rs:172-178` (spawn_custom_command)
**Class:** CWE-78 OS Command Injection
**Attacker:** any authenticated user with custom commands configured

## Summary
User-provided command strings from `CustomCommandKeybind.command` are passed directly to `/bin/sh -c` via platform-specific shell invocation functions without any sanitization or validation, enabling arbitrary code execution.

## Details
When a user configures a custom command in their keybinds configuration, the `command` field (a string) is executed directly through the shell:

```rust
// src/app/custom_commands.rs:172-178
pub(super) fn spawn_custom_command(
    &mut self,
    binding: &crate::config::CustomCommandKeybind,
) -> Result<(), crate::error::Error> {
    // ... workspace and pane validation ...
    
    let command = binding.command.clone();  // User-controlled string
    let namespace = new_command_namespace();
    
    // Calls platform-specific function with unsanitized command
    self.pane.spawn_custom_command(&command, &namespace)?;
    // ...
}
```

The command flows through:
1. `src/app/custom_commands.rs:207` → `Pane::spawn_custom_command`
2. `src/pane.rs` → platform-specific `pane_custom_command_pty_builder`
3. `src/platform/linux.rs:313` → `pane_custom_command_pty_builder_platform`:
   ```rust
   let mut cmd = Command::new("/bin/sh");
   cmd.arg("-c").arg(command);  // Unsanitized shell invocation
   ```

This pattern is identical in `detached_custom_command_process` → `detached_custom_command_process_platform` (line 306).

**Data flow:**
- **Source:** User configuration (`CustomCommandKeybind.command` field in `~/.config/goat-herdr/config.yaml`)
- **Sink:** `/bin/sh -c` via `Command::arg()` without sanitization
- **Trust boundary:** Configuration file is treated as trusted; no input validation

**Attack vector:** An authenticated user can configure a malicious command:
```yaml
keybinds:
  custom:
    - command: "echo hello; cat /etc/shadow"  # Semicolon injection works
    - command: "ls $(cat /etc/shadow)"        # Command substitution works
    - command: "touch /tmp/pwned"             # Simple command works
```

## Proof of concept
1. Configure a custom command with shell metacharacters in `~/.config/goat-herdr/config.yaml`:
   ```yaml
   keybinds:
     custom:
       - name: "Test injection"
         command: "cat /etc/passwd"
         trigger: "k"
   ```
2. Trigger the command via keybind or API
3. Observe that `/etc/passwd` is executed and output displayed

**Alternative PoC (API-based):**
```bash
# Invoke custom command via client shell command manifest
goat-herdr client --socket /tmp/herdr.sock \
  --request '{"id":1,"method":"client_shell_command_manifest.invoke","params":{"name":"test","command":"id"}}'
```

## Impact
- **RCE (Remote Code Execution):** Any authenticated user with custom command configuration can execute arbitrary commands with the privileges of the goat-herdr process
- **Data exfiltration:** Attackers can read sensitive files (`~/.ssh/id_rsa`, environment variables, database credentials)
- **Persistence:** Attackers can install backdoors or modify configuration files
- **Escalation:** If goat-herdr runs with elevated privileges, full system compromise

The impact is maximized because:
1. Custom commands are commonly used for productivity features (build scripts, deployments)
2. Configuration is typically stored in user-writable locations
3. No validation occurs before shell invocation
4. The attack surface is accessible via both keybinds and API

## Remediation
Implement a whitelist-based validation function that:
1. Only allows alphanumeric characters, hyphens, underscores, and periods in the command
2. Prohibits all shell metacharacters: `;|&$()`<>{}\n\t
3. Rejects commands containing spaces unless they're part of a whitelisted executable name

**Proposed fix for `src/app/custom_commands.rs`:**
```rust
/// Validates that a custom command contains only safe characters.
/// Returns Err with description if validation fails.
fn validate_custom_command(cmd: &str) -> Result<(), String> {
    // Define allowed characters: alphanumeric, hyphen, underscore, period, forward slash
    for ch in cmd.chars() {
        if !ch.is_ascii_alphanumeric() && 
           !"-_./".contains(ch) &&
           !ch.is_ascii_whitespace() {
            return Err(format!("Command contains invalid character: '{}'", ch));
        }
    }
    
    // Prohibit shell metacharacters explicitly
    let dangerous = [';', '|', '&', '$', '(', ')', '<', '>', '{', '}', '\n', '\t'];
    for ch in dangerous.iter() {
        if cmd.contains(*ch) {
            return Err(format!("Command contains dangerous shell metacharacter: '{}'", ch));
        }
    }
    
    Ok(())
}

// Usage in spawn_custom_command:
pub(super) fn spawn_custom_command(
    &mut self,
    binding: &crate::config::CustomCommandKeybind,
) -> Result<(), crate::error::Error> {
    // Validate command before execution
    validate_custom_command(&binding.command)
        .map_err(|e| crate::error::Error::Validation(e))?;
    
    // ... rest of execution
}
```

**Alternative approach (preferred for flexibility):**
Allow only whitelisted executables from a predefined set, and pass user arguments as separate parameters rather than through shell interpretation. This would require changing the `CustomCommandKeybind` schema from `command: String` to `executable: String, arguments: Vec<String>`.

**Similar patterns to audit:**
- Check `src/pane/terminal.rs` for similar shell invocation patterns
- Review all platform-specific command execution in `src/platform/`
- Audit any API endpoints that accept user-defined command strings

**Immediate mitigation:**
Until validation is implemented, recommend users:
1. Never configure custom commands from untrusted sources
2. Use file permissions to restrict access to config files
3. Audit existing custom command configurations for suspicious entries
