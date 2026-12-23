// The parts of CodeMirror 6 that the skill editor uses, bundled into one
// module. Run `npm ci && node build.js` here after a change to this file or
// to package.json; the build writes ../assets/codemirror-6.mjs.gz and its
// licenses, and a test fails until it has run.
export { EditorState, Compartment } from "@codemirror/state";
export {
  EditorView,
  keymap,
  lineNumbers,
  highlightActiveLine,
  highlightActiveLineGutter,
  drawSelection,
  highlightSpecialChars,
  placeholder,
} from "@codemirror/view";
export { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
export { searchKeymap, highlightSelectionMatches } from "@codemirror/search";
export { syntaxHighlighting, HighlightStyle, bracketMatching, indentOnInput } from "@codemirror/language";
export { tags } from "@lezer/highlight";
export { linter, lintGutter, setDiagnostics } from "@codemirror/lint";
export { markdown } from "@codemirror/lang-markdown";
export { yamlFrontmatter } from "@codemirror/lang-yaml";
export { unifiedMergeView, getOriginalDoc } from "@codemirror/merge";
