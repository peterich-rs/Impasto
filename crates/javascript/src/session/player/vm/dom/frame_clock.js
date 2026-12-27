(acquireFrameRate, isReduceMotion) => {
  const validateMaxDt = (value, label) => {
    if (value === undefined) return undefined;
    if (typeof value !== "number" || Number.isNaN(value) || value <= 0) {
      throw new TypeError(`${label} maxDtMs must be a positive number or Infinity`);
    }
    return value;
  };

  const createFrameClock = (options) => {
    if (options !== undefined && (typeof options !== "object" || options === null)) {
      throw new TypeError("createFrameClock options must be an object");
    }
    const maxDtMs = options && options.maxDtMs !== undefined
      ? validateMaxDt(options.maxDtMs, "createFrameClock")
      : Infinity;
    const frameRatePolicy = options && options.frameRate !== undefined
      ? options.frameRate
      : false;

    const listeners = new Set();
    let rafId = 0;
    let paused = false;
    let disposed = false;
    let lastTickMs = null;
    let releaseFrameRate = null;

    const syncFrameRate = () => {
      const shouldHold = !disposed && !paused && listeners.size > 0 && frameRatePolicy !== false;
      if (shouldHold && releaseFrameRate === null) {
        releaseFrameRate = acquireFrameRate(frameRatePolicy);
      } else if (!shouldHold && releaseFrameRate !== null) {
        const release = releaseFrameRate;
        releaseFrameRate = null;
        release();
      }
    };

    const cancelScheduled = () => {
      if (rafId !== 0) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      syncFrameRate();
    };

    const schedule = () => {
      if (disposed || paused || listeners.size === 0 || rafId !== 0) return;
      if (lastTickMs === null) {
        lastTickMs = performance.now();
      }
      syncFrameRate();
      rafId = requestAnimationFrame(onRaf);
    };

    const dispatchTick = (rawDtMs, nowMs) => {
      const dtMs = rawDtMs > 0 ? Math.min(maxDtMs, rawDtMs) : 0;
      const snapshot = Array.from(listeners);
      let hasError = false;
      let firstError;
      for (let i = 0; i < snapshot.length; i++) {
        const entry = snapshot[i];
        if (!listeners.has(entry) || disposed) continue;
        try {
          if (entry.fn(dtMs, nowMs) === false) {
            listeners.delete(entry);
          }
        } catch (error) {
          if (!hasError) {
            hasError = true;
            firstError = error;
          }
        }
      }
      if (listeners.size === 0) {
        lastTickMs = null;
        cancelScheduled();
      } else if (!paused && !disposed) {
        schedule();
      }
      if (hasError) {
        throw firstError;
      }
    };

    const onRaf = (nowMs) => {
      rafId = 0;
      if (disposed || paused || listeners.size === 0) {
        syncFrameRate();
        return;
      }
      const rawDt = lastTickMs === null ? 0 : nowMs - lastTickMs;
      lastTickMs = lastTickMs === null ? nowMs : Math.max(lastTickMs, nowMs);
      dispatchTick(rawDt, nowMs);
    };

    return {
      subscribe(callback) {
        if (typeof callback !== "function") {
          throw new TypeError("FrameClock.subscribe requires a callback function");
        }
        if (disposed) {
          return () => {};
        }
        const entry = { fn: callback };
        const wasEmpty = listeners.size === 0;
        listeners.add(entry);
        try {
          if (wasEmpty && !paused) {
            lastTickMs = performance.now();
            schedule();
          } else {
            syncFrameRate();
          }
        } catch (error) {
          listeners.delete(entry);
          if (listeners.size === 0) {
            lastTickMs = null;
          }
          throw error;
        }
        let active = true;
        return () => {
          if (!active) return;
          active = false;
          listeners.delete(entry);
          if (listeners.size === 0) {
            lastTickMs = null;
            cancelScheduled();
          }
        };
      },
      get running() {
        return !disposed && !paused && listeners.size > 0;
      },
      get size() {
        return listeners.size;
      },
      pause() {
        if (disposed || paused) return;
        paused = true;
        lastTickMs = null;
        cancelScheduled();
      },
      resume() {
        if (disposed || !paused) return;
        paused = false;
        if (listeners.size > 0) {
          lastTickMs = null;
          schedule();
        }
      },
      step(dtMs) {
        if (disposed) return;
        if (typeof dtMs !== "number" || !Number.isFinite(dtMs) || dtMs < 0) {
          throw new TypeError("FrameClock.step requires a finite non-negative dtMs");
        }
        const base = lastTickMs === null ? performance.now() : lastTickMs;
        const nextNow = base + dtMs;
        lastTickMs = nextNow;
        dispatchTick(dtMs, nextNow);
      },
      dispose() {
        if (disposed) return;
        disposed = true;
        listeners.clear();
        lastTickMs = null;
        cancelScheduled();
      },
    };
  };

  const sharedClock = createFrameClock();

  const createAnimationLoop = (step, options) => {
    if (typeof step !== "function") {
      throw new TypeError("createAnimationLoop requires a step callback");
    }
    if (options !== undefined && (typeof options !== "object" || options === null)) {
      throw new TypeError("createAnimationLoop options must be an object");
    }
    const maxDtMs = options && options.maxDtMs !== undefined
      ? validateMaxDt(options.maxDtMs, "createAnimationLoop")
      : 50;
    const frameRatePolicy = options && options.frameRate !== undefined
      ? options.frameRate
      : "high";
    const respectReduceMotion = options && options.respectReduceMotion !== undefined
      ? Boolean(options.respectReduceMotion)
      : true;
    const clock = options && options.clock !== undefined ? options.clock : sharedClock;
    if (!clock || typeof clock.subscribe !== "function") {
      throw new TypeError("createAnimationLoop clock must provide a subscribe method");
    }

    let unsubscribe = null;
    let releaseFrameRate = null;

    const stop = () => {
      if (unsubscribe !== null) {
        const off = unsubscribe;
        unsubscribe = null;
        off();
      }
      if (releaseFrameRate !== null) {
        const release = releaseFrameRate;
        releaseFrameRate = null;
        release();
      }
    };

    const start = () => {
      if (unsubscribe !== null) return;
      if (respectReduceMotion && isReduceMotion()) return;
      if (frameRatePolicy !== false) {
        releaseFrameRate = acquireFrameRate(frameRatePolicy);
      }
      try {
        unsubscribe = clock.subscribe((dtMs, nowMs) => {
          if (respectReduceMotion && isReduceMotion()) {
            stop();
            return false;
          }
          const clampedDt = dtMs > 0 ? Math.min(maxDtMs, dtMs) : 0;
          if (step(clampedDt, nowMs) === false) {
            stop();
            return false;
          }
          return true;
        });
      } catch (error) {
        stop();
        throw error;
      }
    };

    return {
      start,
      stop,
      get running() {
        return unsubscribe !== null;
      },
    };
  };

  return { createFrameClock, createAnimationLoop };
}
