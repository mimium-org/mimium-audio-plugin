declare global {
  interface Window {
    ipc?: {
      postMessage: (message: string) => void;
    };
    __onPluginMessage?: (message: PluginMessage) => void;
  }
}

export type PluginCommand =
  | {
      type: "set_source";
      source: string;
    }
  | {
      type: "compile_source";
      // The user has only stopped typing. The plugin ignores this while the host plays.
      automatic: boolean;
    }
  | {
      type: "request_state";
    }
  | {
      type: "clipboard_write";
      text: string;
    }
  | {
      type: "clipboard_read";
      request_id: string;
    }
  | {
      type: "set_knob";
      index: number;
      name?: string;
      value?: number;
    }
  | {
      type: "request_global_settings";
    }
  | {
      type: "save_global_settings";
      library_path: string;
    }
  | {
      type: "request_examples";
    }
  | {
      type: "load_example";
      filename: string;
    }
  | {
      type: "start_ai_session" | "stop_ai_session" | "external_source_taken" | "external_source_refused";
    }
  | {
      type: "resolve_conflict";
      use_file: boolean;
    };

export type AiSession = {
  active: boolean;
  program_path: string;
  prompt: string;
  // The file and the editor changed at the same time.
  conflict: boolean;
  error: string | null;
};

// Lines and columns count from 1, as in Monaco.
export type ErrorMarker = {
  message: string;
  start_line: number;
  start_column: number;
  end_line: number;
  end_column: number;
};

export type PluginMessage =
  | {
      type: "editor_state";
      source: string;
      ok: boolean;
      message: string;
      // The errors at a place in `source`. Others are only in `message`.
      markers: ErrorMarker[];
    }
  | {
      type: "compile_result";
      source: string;
      ok: boolean;
      message: string;
      // The errors at a place in `source`. Others are only in `message`.
      markers: ErrorMarker[];
    }
  | {
      type: "transport";
      playing: boolean;
    }
  | {
      type: "clipboard_read_result";
      request_id: string;
      ok: boolean;
      text: string | null;
      message: string;
    }
  | {
      type: "knob_state";
      knobs: Array<{
        index: number;
        name: string;
        // From 0 to 1; min and max are what these stand for in the program.
        value: number;
        min: number;
        max: number;
      }>;
    }
  | {
      type: "global_settings";
      settings: {
        library_path: string;
      };
    }
  | {
      type: "save_settings_result";
      ok: boolean;
      message: string;
    }
  | {
      type: "example_list";
      examples: Array<{
        filename: string;
      }>;
    }
  | {
      type: "about_info";
      about: {
        plugin_version: string;
        mimium_compiler_version: string;
        repository_url: string;
      };
    }
  | {
      type: "external_source";
      source: string;
      // The text that this one replaces.
      base: string;
      // The user asked for this one, so that it also replaces another text.
      chosen: boolean;
    }
  | {
      type: "ai_session";
      session: AiSession;
    };

type PluginMessageCallback = (message: PluginMessage) => void;

const listeners = new Set<PluginMessageCallback>();

function dispatchPluginMessage(message: PluginMessage): void {
  for (const listener of listeners) {
    listener(message);
  }
}

window.__onPluginMessage = dispatchPluginMessage;

function sendToPlugin(message: PluginCommand): void {
  const postMessage = window.ipc?.postMessage;
  if (!postMessage) {
    return;
  }

  postMessage(JSON.stringify(message));
}

export function setSource(source: string): void {
  sendToPlugin({ type: "set_source", source });
}

export function compileSource(automatic: boolean): void {
  sendToPlugin({ type: "compile_source", automatic });
}

export function requestState(): void {
  sendToPlugin({ type: "request_state" });
}

export function writeClipboardText(text: string): void {
  sendToPlugin({ type: "clipboard_write", text });
}

export function requestClipboardRead(requestId: string): void {
  sendToPlugin({ type: "clipboard_read", request_id: requestId });
}

export function setKnob(index: number, payload: { name?: string; value?: number }): void {
  sendToPlugin({
    type: "set_knob",
    index,
    ...payload,
  });
}

export function requestGlobalSettings(): void {
  sendToPlugin({ type: "request_global_settings" });
}

export function saveGlobalSettings(libraryPath: string): void {
  sendToPlugin({ type: "save_global_settings", library_path: libraryPath });
}

export function requestExamples(): void {
  sendToPlugin({ type: "request_examples" });
}

export function loadExample(filename: string): void {
  sendToPlugin({ type: "load_example", filename });
}

export function startAiSession(): void {
  sendToPlugin({ type: "start_ai_session" });
}

export function stopAiSession(): void {
  sendToPlugin({ type: "stop_ai_session" });
}

export function answerExternalSource(taken: boolean): void {
  sendToPlugin({ type: taken ? "external_source_taken" : "external_source_refused" });
}

export function resolveConflict(useFile: boolean): void {
  sendToPlugin({ type: "resolve_conflict", use_file: useFile });
}

export function onPluginMessage(callback: PluginMessageCallback): () => void {
  listeners.add(callback);
  return () => {
    listeners.delete(callback);
  };
}
