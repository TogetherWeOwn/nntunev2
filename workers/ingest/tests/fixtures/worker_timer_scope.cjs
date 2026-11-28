'use strict';

const { setTimeout, clearTimeout } = require('node:timers');

module.exports = function workerTimerScope() {
  let next = 1;
  const pending = new Map();
  return Object.assign(Object.create(globalThis), {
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
