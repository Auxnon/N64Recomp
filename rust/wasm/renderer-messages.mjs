// Between a game's graphics thread (thread.mjs) and the renderer (renderer.mjs).

/** Kinds of messages. */
export const DRAW = 0;
export const SHOW = 1;
/** In the shared numbers: how many messages were sent, and how many of them were taken. */
export const SENT = 0;
export const TAKEN = 1;
