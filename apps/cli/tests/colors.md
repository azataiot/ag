---
title: The colors of a doc
type: plan
status: awaiting_approval
---

# The colors of a doc

A paragraph with a [link](https://example.com/), `inline code`, **bold** text and a sentence that gets a comment.

> A quote stands beside the text.

| Format | Size | State |
|---|---:|---|
| CSV | 12 | ready |
| JSON | 40 | waits |

> [!NOTE]
> A note.

> [!TIP]
> A tip.

> [!IMPORTANT]
> An important point.

> [!WARNING]
> A warning.

> [!CAUTION]
> A caution.

- [x] Write the file
- [ ] Read it back

## Code

```rust path=src/export.rs
// Writes one row for each record.
#[derive(Debug)]
pub struct Export<'a> { name: &'a str, rows: Vec<u32> }

impl<'a> Export<'a> {
    pub fn total(&self) -> u32 {
        let limit = 0x10;
        println!("{}\n", self.name);
        if self.rows.is_empty() { return 0; }
        self.rows.iter().filter(|r| **r > limit).sum()
    }
}
```

```json
{ "name": "export", "rows": 12, "ready": true, "note": null }
```

```html
<p class="note" id="a">Text &amp; more</p>
```

```yaml
name: export
rows: [1, 2]
```

```diff
--- a/notes.txt
+++ b/notes.txt
@@ -1,2 +1,2 @@
-Old words
+Other words
 Same line
```

```diff viewer=pierre
diff --git a/src/export.rs b/src/export.rs
--- a/src/export.rs
+++ b/src/export.rs
@@ -1,5 +1,6 @@
 // Writes one row for each record.
 pub fn total(rows: &[u32]) -> u32 {
-    let limit = 10;
+    let limit = 12;
+    let name = "export";
     rows.iter().filter(|r| **r > limit).sum()
 }
```

:::question mode=single key=size
Which size?
- [ ] Small (Recommended)
- [ ] Large
:::

## Diagrams

```mermaid
flowchart LR
  A[Read] -->|rows| B{Large?}
  B -->|yes| C[(Store)]
  B -->|no| D([Page])
  subgraph Later
    D --> E[Send]
  end
```

```mermaid
sequenceDiagram
  autonumber
  participant A as Reader
  participant B as Server
  A->>+B: Ask
  Note over A,B: One request
  loop Each row
    B-->>A: Row
  end
  alt Large
    B-->>-A: Page
  else Small
    B-->>A: All
  end
```

```mermaid
classDiagram
  class Export {
    +name: String
    +total() u32
  }
  Export <|-- Sheet
  note for Sheet "Opens in a browser"
```

```mermaid
stateDiagram-v2
  [*] --> Draft
  Draft --> Ready: check
  state Ready {
    [*] --> Waits
    Waits --> Read
  }
  Ready --> [*]
```

```mermaid
erDiagram
  DOC ||--o{ COMMENT : has
  DOC {
    string name
    int revision
  }
```

```mermaid
gantt
  title Export
  dateFormat YYYY-MM-DD
  section Build
  Write :done, a, 2026-01-01, 3d
  Test :active, b, after a, 3d
  section Ship
  Check :crit, c, after b, 2d
  Send :d, after c, 2d
```

```mermaid
pie showData
  title Rows
  "CSV" : 40
  "JSON" : 30
  "Text" : 20
  "Other" : 10
```

```mermaid
gitGraph
  commit
  branch side
  commit tag: "v1"
  checkout main
  commit
  merge side
```

```mermaid
mindmap
  root((Export))
    Formats
      CSV
      JSON
    Limits
      Size
```

```mermaid
timeline
  title Export
  2026-01 : Write
  2026-02 : Test : Check
  2026-03 : Send
```

```mermaid
journey
  title Export
  section Ask
    Open: 5: Reader
    Wait: 2: Reader, Server
```

```mermaid
quadrantChart
  title Work
  x-axis Low --> High
  y-axis Small --> Large
  quadrant-1 Now
  quadrant-2 Plan
  quadrant-3 Drop
  quadrant-4 Later
  Export: [0.3, 0.6]
```

```mermaid
xychart-beta
  title "Rows"
  x-axis [jan, feb, mar]
  y-axis "Rows" 0 --> 100
  bar [10, 40, 80]
  line [10, 40, 80]
```
