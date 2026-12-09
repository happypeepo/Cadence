<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";

  type Mode = "hold" | "toggle";
  type Settings = { engine: string; language: string | null; hotkey: string; mode: Mode; wake_word: boolean };
  type Status = { engine: string; engine_info: { id: string; license?: string } | null; error: string | null; listening: boolean; note: string | null };

  const names: Record<string, string> = {
    ar: "Arabic", de: "German", el: "Greek", en: "English", es: "Spanish", fr: "French", it: "Italian",
    ja: "Japanese", ko: "Korean", nl: "Dutch", pl: "Polish", pt: "Portuguese", vi: "Vietnamese", zh: "Chinese",
  };

  let settings = $state<Settings | null>(null);
  let status = $state<Status | null>(null);
  let engines = $state<string[]>([]);
  let languages = $state<string[]>([]);
  let saveError = $state<string | null>(null);
  let saved = $state(false);

  onMount(() => {
    invoke<{ settings: Settings; status: Status; engines: string[]; languages: string[] }>("get_state").then((s) => {
      settings = s.settings;
      status = s.status;
      engines = s.engines;
      languages = s.languages;
    });
    const off = listen<Status>("status", (e) => (status = e.payload));
    return () => { off.then((f) => f()); };
  });

  async function save(event: Event) {
    event.preventDefault();
    saveError = null;
    saved = false;
    try {
      await invoke("save_settings", { settings });
      saved = true;
    } catch (e) {
      saveError = String(e);
    }
  }

  const engineLabel = (s: Status) =>
    s.engine === "ready" ? `Ready · ${s.engine_info?.id ?? ""}` : s.engine === "error" ? "Engine failed to start" : "Starting engine…";
</script>

<main>
  <h1>Cadence</h1>

  {#if status}
    <section class="status" aria-live="polite">
      <p class:ok={status.engine === "ready"} class:bad={status.engine === "error"}>{engineLabel(status)}</p>
      {#if status.error}<p class="bad detail">{status.error}</p>{/if}
      <p>{status.listening ? "Listening…" : `Hold ${settings?.hotkey ?? "the hotkey"} to dictate.`}</p>
      {#if status.note}<p class="detail">{status.note}</p>{/if}
    </section>
  {/if}

  {#if settings}
    <form onsubmit={save}>
      <label>
        Engine
        <select bind:value={settings.engine}>
          {#each engines as id}<option value={id}>{id}</option>{/each}
        </select>
      </label>
      <label>
        Language
        <select bind:value={settings.language}>
          <option value={null}>Detect automatically</option>
          {#each languages as code}<option value={code}>{names[code] ?? code}</option>{/each}
        </select>
      </label>
      <label>
        Hotkey
        <input bind:value={settings.hotkey} placeholder="Alt+Space" spellcheck="false" />
      </label>
      <fieldset>
        <legend>Hotkey mode</legend>
        <label class="inline"><input type="radio" bind:group={settings.mode} value="hold" /> Hold to talk (tap to toggle)</label>
        <label class="inline"><input type="radio" bind:group={settings.mode} value="toggle" /> Tap to start, tap to stop</label>
      </fieldset>
      <label class="inline">
        <input type="checkbox" bind:checked={settings.wake_word} disabled />
        Wake word (not built yet)
      </label>
      <button type="submit">Save</button>
      {#if saveError}<p class="bad" role="alert">{saveError}</p>{/if}
      {#if saved}<p class="ok">Saved.</p>{/if}
    </form>
  {/if}
</main>

<style>
  :global(body) {
    margin: 0;
    font: 14px/1.4 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    color: #1d1d1f;
    background: #f5f5f7;
  }
  main { padding: 20px 24px; }
  h1 { font-size: 20px; margin: 0 0 12px; }
  .status { background: #fff; border-radius: 10px; padding: 10px 14px; margin-bottom: 16px; }
  .status p { margin: 4px 0; }
  .detail { font-size: 12px; color: #6e6e73; }
  .ok { color: #1a7f37; }
  .bad { color: #c62828; }
  form { display: grid; gap: 12px; }
  label { display: grid; gap: 4px; font-weight: 500; }
  label.inline { display: flex; gap: 8px; align-items: center; font-weight: 400; }
  fieldset { border: 0; padding: 0; margin: 0; display: grid; gap: 4px; }
  legend { font-weight: 500; margin-bottom: 4px; }
  select, input:not([type]) { font: inherit; padding: 6px 8px; border: 1px solid #c7c7cc; border-radius: 6px; background: #fff; }
  button { justify-self: start; font: inherit; padding: 6px 16px; border-radius: 6px; border: 0; background: #0a64d8; color: #fff; }
  button:focus-visible, select:focus-visible, input:focus-visible { outline: 2px solid #0a64d8; outline-offset: 2px; }
  @media (prefers-color-scheme: dark) {
    :global(body) { color: #f5f5f7; background: #1c1c1e; }
    .status, select, input:not([type]) { background: #2c2c2e; color: inherit; border-color: #48484a; }
    .detail { color: #a1a1a6; }
    .ok { color: #4cc26b; }
    .bad { color: #ff6b6b; }
  }
</style>
