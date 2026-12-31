// SPDX-License-Identifier: Apache-2.0
// Put into the page by record.py. The page stays the game's own, but what happens is decided by the adapter: each
// action of the page's queue is sent to record.py, and the state that comes back is what the page shows.
window.ptLive = game => {
  // synchronous, because the game's queue is: the page reads the new state as soon as dequeue returns
  const call = (path, body) => {
    const x = new XMLHttpRequest();
    x.open(body ? "POST" : "GET", path, false);
    x.send(body && JSON.stringify(body));
    if (x.status !== 200) { alert(`The recorder did not answer: ${x.responseText || x.status}`); throw new Error("recorder"); }
    return JSON.parse(x.responseText);
  };
  const show = view => {
    game.state = view.g;
    window.ptRewards = view.rewards.length ? view.rewards : null;
    if (view.over) setTimeout(() => { document.title = "Run over: go back to the terminal"; }, 0);
  };
  const future = [];
  show(call("/pt/state"));
  game.enqueue = action => future.push(action);
  game.dequeue = () => { const action = future.shift(); if (action) show(call("/pt/action", action)); };
  game.undo = game.redo = () => null; // a recorded run has no undo, and the console's cheats are not sent
  return game;
};
