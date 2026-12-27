import * as monaco from "monaco-editor";
import type { ErrorMarker } from "../ipc";

const OWNER = "mimium-compiler";
const MAX_INLINE_LENGTH = 120;
// Between the code and the message, with spaces that do not collapse.
const GAP = "\u00a0".repeat(4);

const withoutCarriageReturns = (text: string) => text.replace(/\r\n?/g, "\n");

/** Underlines the errors of the compiler in the code, with the message at the end of the line and on hover. */
export class ErrorHighlights {
  private readonly lines: monaco.editor.IEditorDecorationsCollection;

  constructor(private readonly editor: monaco.editor.IStandaloneCodeEditor) {
    this.lines = editor.createDecorationsCollection();
  }

  clear(): void {
    this.show("", []);
  }

  /** The places are only right in `source`: after the user has typed on, nothing is marked until the next result. */
  show(source: string, markers: ErrorMarker[]): void {
    const model = this.editor.getModel();
    if (!model) {
      return;
    }
    const isCurrent = withoutCarriageReturns(source) === withoutCarriageReturns(model.getValue());
    const shown = isCurrent ? markers : [];

    monaco.editor.setModelMarkers(
      model,
      OWNER,
      shown.map((marker) => ({
        severity: monaco.MarkerSeverity.Error,
        message: marker.message,
        startLineNumber: marker.start_line,
        startColumn: marker.start_column,
        endLineNumber: marker.end_line,
        endColumn: marker.end_column,
      }))
    );

    const messages = new Map<number, string[]>();
    for (const marker of shown) {
      const onLine = messages.get(marker.start_line) ?? [];
      if (!onLine.includes(marker.message)) {
        onLine.push(marker.message);
      }
      messages.set(marker.start_line, onLine);
    }
    this.lines.set(
      [...messages].map(([line, onLine]) => {
        const text = onLine.join(" / ").replace(/\s+/g, " ");
        const end = model.getLineMaxColumn(line);
        return {
          range: new monaco.Range(line, end, line, end),
          options: {
            isWholeLine: true,
            className: "error-line",
            showIfCollapsed: true,
            after: {
              content: GAP + (text.length > MAX_INLINE_LENGTH ? `${text.slice(0, MAX_INLINE_LENGTH)}…` : text),
              inlineClassName: "error-line-message",
              cursorStops: monaco.editor.InjectedTextCursorStops.None,
            },
          },
        };
      })
    );
  }
}
