'use strict';

const { setTimeout, clearTimeout } = require('node:timers');

module.exports = function workerTimerScope() {
  let next = 1;
  const pending = new Map();
  // Node's lazy crypto getter requires the host global as its receiver.
  const scope = Object.create(globalThis, { crypto: { value: globalThis.crypto } });
  return Object.assign(scope, {
    setTimeout(callback, delay, ...args) {
      const id = next++;
      pending.set(id, setTimeout(() => {
        if (pending.delete(id)) callback(...args);
      }, delay));
      return id;
    },
    clearTimeout(id) {
      const timer = pending.get(id);
      pending.delete(id);
      clearTimeout(timer);
    },
  });
};
