import { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useStore } from "../store";

export interface HarbourDependencyStatus {
  yt_dlp_version: string;
  ffmpeg_version: string;
  deno_version: string;
  yt_dlp_updated: boolean;
  ffmpeg_updated: boolean;
  deno_updated: boolean;
  is_updating: boolean;
  current_status: string;
  message: string;
}

// Module-level singleton state that persists across all view switches!
let globalIsUpdating = false;
let globalStatusText: string | null = null;
let globalEngineInfo: HarbourDependencyStatus | null = null;
let globalError: string | null = null;
const listeners = new Set<() => void>();

let dependencyCheckPromise: Promise<void> | null = null;

function notify() {
  listeners.forEach((fn) => {
    try {
      fn();
    } catch (e) {
      console.error(e);
    }
  });
}

export function isDependencyInstalled(version: string | null | undefined): boolean {
  return !!version && version !== "Not installed";
}

function allDependenciesInstalledStatus(info: HarbourDependencyStatus | null): boolean {
  return (
    !!info &&
    isDependencyInstalled(info.yt_dlp_version) &&
    isDependencyInstalled(info.ffmpeg_version) &&
    isDependencyInstalled(info.deno_version)
  );
}

let isGlobalListening = false;
function ensureGlobalListeners() {
  if (isGlobalListening) return;
  isGlobalListening = true;

  listen<string>("harbour-dependencies-status", (e) => {
    globalStatusText = e.payload;
    notify();
  });
  listen<number>("harbour-download-progress-ytdlp", (e) => {
    globalStatusText = `yt-dlp: ${Math.round(e.payload)}%`;
    notify();
  });
  listen<number>("harbour-download-progress-ffmpeg", (e) => {
    globalStatusText = `FFmpeg: ${Math.round(e.payload)}%`;
    notify();
  });
  listen<number>("harbour-download-progress-deno", (e) => {
    globalStatusText = `Deno: ${Math.round(e.payload)}%`;
    notify();
  });
}

async function fetchDependencyStatus(): Promise<HarbourDependencyStatus> {
  const res = await invoke<HarbourDependencyStatus>("get_dependencies_status");
  globalEngineInfo = res;
  return res;
}

async function waitForBackendIdle(): Promise<void> {
  while (true) {
    await new Promise((resolve) => setTimeout(resolve, 750));
    try {
      const res = await fetchDependencyStatus();
      if (res.is_updating) {
        globalIsUpdating = true;
        if (res.current_status) {
          globalStatusText = res.current_status;
        }
        notify();
      } else {
        globalIsUpdating = false;
        globalStatusText = null;
        notify();
        return;
      }
    } catch {
      // Backend temporarily unavailable; keep waiting for it to finish.
    }
  }
}

// Checks yt-dlp, FFmpeg and Deno and automatically downloads any that are missing.
async function checkAndEnsureDependencies(): Promise<void> {
  if (dependencyCheckPromise) return dependencyCheckPromise;

  dependencyCheckPromise = (async () => {
    globalError = null;
    try {
      let res = await fetchDependencyStatus();
      notify();

      if (res.is_updating) {
        globalIsUpdating = true;
        if (res.current_status) globalStatusText = res.current_status;
        notify();
        await waitForBackendIdle();
        if (!allDependenciesInstalledStatus(globalEngineInfo)) {
          throw new Error("Harbour dependencies are still missing after update.");
        }
        return;
      }

      if (allDependenciesInstalledStatus(res)) {
        return;
      }

      globalIsUpdating = true;
      globalStatusText = "Downloading missing Harbour dependencies...";
      notify();

      try {
        await invoke<string>("ensure_dependencies");
      } catch (ensureError) {
        // Another dependency task may have started between our check and call.
        try {
          res = await fetchDependencyStatus();
        } catch {}
        if (res?.is_updating) {
          globalIsUpdating = true;
          if (res.current_status) globalStatusText = res.current_status;
          notify();
          await waitForBackendIdle();
        } else {
          throw ensureError;
        }
      }

      try {
        res = await fetchDependencyStatus();
      } catch {}

      if (!allDependenciesInstalledStatus(res)) {
        throw new Error("Some Harbour dependencies are still missing.");
      }
    } catch (err: any) {
      globalError = typeof err === "string" ? err : err?.message || String(err);
      try {
        await fetchDependencyStatus();
      } catch {}
    } finally {
      globalIsUpdating = false;
      globalStatusText = null;
      notify();
      dependencyCheckPromise = null;
    }
  })();

  return dependencyCheckPromise;
}

export function useHarbourDependencies() {
  const [isUpdating, setIsUpdating] = useState(globalIsUpdating);
  const [statusText, setStatusText] = useState(globalStatusText);
  const [engineInfo, setEngineInfo] = useState<HarbourDependencyStatus | null>(globalEngineInfo);
  const [dependencyError, setDependencyError] = useState<string | null>(globalError);

  useEffect(() => {
    ensureGlobalListeners();

    const updateFromGlobal = () => {
      setIsUpdating(globalIsUpdating);
      setStatusText(globalStatusText);
      setEngineInfo(globalEngineInfo);
      setDependencyError(globalError);
    };

    listeners.add(updateFromGlobal);
    updateFromGlobal();

    // Check for missing dependencies and download them automatically.
    void checkAndEnsureDependencies();

    return () => {
      listeners.delete(updateFromGlobal);
    };
  }, []);

  const updateDependencies = async () => {
    if (globalIsUpdating) return;
    globalIsUpdating = true;
    globalError = null;
    globalStatusText = "Looking for updates...";
    notify();

    try {
      const res = await invoke<HarbourDependencyStatus>("update_harbour_dependencies");
      globalEngineInfo = res;
      notify();
      useStore.getState().addNotification(
        `Harbour dependencies updated! yt-dlp: ${res.yt_dlp_version} - FFmpeg: ${res.ffmpeg_version} - Deno: ${res.deno_version}`,
        "success",
        5000,
        false,
        "Dependencies Updated"
      );
    } catch (err: any) {
      console.error("Failed to update engine dependencies:", err);
      globalError = typeof err === "string" ? err : err?.message || String(err);
      try {
        await fetchDependencyStatus();
      } catch {}
      useStore.getState().addNotification(
        `Failed to update dependencies: ${err?.message || err}`,
        "error",
        5000
      );
    } finally {
      globalIsUpdating = false;
      globalStatusText = null;
      notify();
    }
  };

  const retryDependencies = async () => {
    await checkAndEnsureDependencies();
  };

  const dependenciesReady = allDependenciesInstalledStatus(engineInfo);

  return {
    isUpdating,
    statusText,
    engineInfo,
    dependenciesReady,
    dependencyError,
    updateDependencies,
    retryDependencies,
  };
}
