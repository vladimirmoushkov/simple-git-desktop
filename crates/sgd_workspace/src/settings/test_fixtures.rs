//! Text fixtures the settings tests share.

/// The shape R32 wrote (the C# tests' `R32Json`).
pub(crate) const R32_JSON: &str = r#"
        {
          "GitPath": "C:\\Program Files\\Git\\cmd\\git.exe",
          "EditorPath": null,
          "DefaultAuthorName": "Alex Morgan",
          "DefaultAuthorEmail": "alex@example.invalid",
          "AuthorProfiles": [ { "Name": "Alex Morgan", "Email": "alex@example.invalid", "IsComplete": true } ],
          "AuthorByRepository": { "C:/dev/orchard/.git/": { "Name": "Alex", "Email": "a@example.invalid", "IsComplete": true } },
          "RemoteAuthentications": [
            { "CommonDirectory": "C:\\dev\\orchard\\.git", "Remote": "origin",
              "Authentication": { "Kind": 2, "ClientPath": "C:\\Windows\\System32\\OpenSSH\\ssh.exe", "KeyPath": "C:\\keys\\id" } },
            { "CommonDirectory": "C:\\dev\\orchard\\.git", "Remote": "mirror",
              "Authentication": { "Kind": 1, "ClientPath": null, "KeyPath": null } }
          ],
          "Recent": [
            { "CommonDirectory": "C:\\dev\\orchard\\.git", "MainPath": "C:\\dev\\orchard", "CheckoutPath": "C:\\dev\\orchard", "Alias": "orchard", "Caption": "orchard" },
            { "CommonDirectory": "C:\\dev\\other\\.git", "MainPath": "C:\\dev\\other", "CheckoutPath": "C:\\dev\\other", "Alias": null, "Caption": "other" }
          ],
          "FutureSetting": { "Value": "kept" }
        }
        "#;
