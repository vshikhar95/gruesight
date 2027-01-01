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
    // the game shows no screen of its own after the winning card, so the recorder says that the run has ended
    if (view.over) setTimeout(() => {
      document.title = "Run over: go back to the terminal";
      if (view.g.player.currentHealth < 1 || document.getElementById("pt-over")) return; // the game has a death screen
      const note = document.createElement("div");
      note.id = "pt-over";
      const boss = view.g.dungeon.graph[view.g.dungeon.graph.length - 1][0].room;
      note.textContent = (boss.monsters.every(m => m.currentHealth < 1) ? "You beat the boss. " : "The run is over. ") +
        "It is recorded: close this tab, the terminal has the result.";
      note.style.cssText = "position:fixed;inset:35% 0 auto 0;z-index:10000;padding:2rem;text-align:center;font-size:1.6rem;background:#111;color:#fff";
      document.body.appendChild(note);
    }, 0);
  };
  const future = [];
  show(call("/pt/state"));
  game.enqueue = action => future.push(action);
  game.dequeue = () => { const action = future.shift(); if (action) show(call("/pt/action", action)); };
  game.undo = game.redo = () => null; // a recorded run has no undo, and the console's cheats are not sent
  return game;
};
