export default {
  kind: 'todo',
  label: '할 일',
  note: '할 일을 적고 체크하며 관리해요.',
  defaults: { hideDone: false },
  fields: [{ key: 'hideDone', label: '완료한 항목 숨기기', type: 'toggle' }],
  css: `
    .k-todo { display: flex; flex-direction: column; padding: 6cqmin 6cqmin; gap: 3cqmin; }
    .k-todo .head { display: flex; align-items: center; justify-content: space-between; gap: 2cqmin; padding: 0 1cqmin; font-size: 6.6cqmin; font-weight: 600; }
    .k-todo .head-right { display: flex; align-items: center; gap: 2cqmin; min-width: 0; }
    .k-todo .head span { font-size: 4.8cqmin; font-weight: 400; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
    .k-todo .head span b { color: var(--accent); font-weight: 600; }
    .k-todo .clear-done {
      font: inherit; font-size: 4cqmin; font-weight: 500; padding: 0.8cqmin 2.4cqmin;
      color: var(--muted); background: var(--raised); border: 1px solid var(--line-strong);
      border-radius: 99px; cursor: pointer; white-space: nowrap;
      transition: color 0.15s, background 0.15s, border-color 0.15s;
    }
    .k-todo .clear-done:hover { color: var(--danger); background: var(--raised-hover); border-color: color-mix(in srgb, var(--danger) 50%, var(--line-strong)); }
    .k-todo input {
      box-sizing: border-box; width: 100%; font: inherit; font-size: 5.2cqmin; padding: 2.2cqmin 4.5cqmin;
      color: var(--text); background: var(--field-bg); border: 1px solid var(--line-strong); border-radius: 99px;
      outline: none; transition: border-color 0.15s, background 0.15s;
    }
    .k-todo input::placeholder { color: var(--muted); }
    .k-todo input:focus { border-color: var(--accent); background: rgba(255, 255, 255, 0.11); }
    .k-todo input.edit { flex: 1; min-width: 0; width: auto; font-size: inherit; padding: 0.8cqmin 2.4cqmin; border-radius: 2.4cqmin; }
    .k-todo ul { flex: 1; min-height: 0; margin: 0; padding: 0; list-style: none; overflow-y: auto; display: flex; flex-direction: column; gap: 0.8cqmin; }
    .k-todo li { display: flex; align-items: center; gap: 2.8cqmin; padding: 1.8cqmin 2.4cqmin; font-size: 5.4cqmin; border-radius: 3.4cqmin; transition: background 0.15s; }
    .k-todo li:not(.none):hover { background: rgba(255, 255, 255, 0.08); }
    .k-todo .box {
      flex: none; width: 1.25em; height: 1.25em; box-sizing: border-box; display: grid; place-items: center;
      border: 1.5px solid rgba(255, 255, 255, 0.45); border-radius: 50%; background: none; padding: 0;
      cursor: pointer; color: var(--on-accent); font-size: 0.78em; font-weight: 700; line-height: 1;
      transition: background 0.15s, border-color 0.15s, box-shadow 0.15s;
    }
    .k-todo .done .box { background: var(--accent); border-color: var(--accent); box-shadow: 0 0 10px color-mix(in srgb, var(--accent) 50%, transparent); }
    .k-todo .text { flex: 1; min-width: 0; overflow-wrap: anywhere; cursor: pointer; }
    .k-todo .done .text { text-decoration: line-through; color: var(--muted); }
    .k-todo .del { flex: none; background: none; border: 0; border-radius: 99px; color: var(--muted); font-size: 1.1em; line-height: 1; cursor: pointer; padding: 0.1em 0.35em; opacity: 0.7; transition: color 0.15s, opacity 0.15s; }
    .k-todo .del:hover { color: var(--danger); opacity: 1; }
    .k-todo .none { color: var(--muted); font-size: 5cqmin; padding: 2cqmin 1cqmin; }
  `,
  mount(root, ctx) {
    let items = Array.isArray(ctx.data?.items) ? ctx.data.items : [];
    const save = () => ctx.saveData({ items });
    const pendingClicks = new Map();
    let editingItem = null;

    function clearPending(item) {
      const t = pendingClicks.get(item);
      if (t) {
        clearTimeout(t);
        pendingClicks.delete(item);
      }
    }

    const head = document.createElement('div');
    head.className = 'head';
    const input = document.createElement('input');
    input.placeholder = '할 일 추가';
    input.maxLength = 200;
    input.setAttribute('aria-label', '할 일 추가');
    const list = document.createElement('ul');
    root.replaceChildren(head, input, list);

    function startEdit(item, textEl) {
      editingItem = item;
      const edit = document.createElement('input');
      edit.type = 'text';
      edit.className = 'edit';
      edit.value = item.text;
      edit.maxLength = 200;
      edit.setAttribute('aria-label', '할 일 수정');
      let finished = false;
      const finish = (commit) => {
        if (finished) return;
        finished = true;
        if (editingItem === item) editingItem = null;
        if (commit) {
          const next = edit.value.trim();
          if (next && next !== item.text) {
            item.text = next;
            save();
          }
        }
        draw();
      };
      edit.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' && !e.isComposing) {
          e.preventDefault();
          finish(true);
        } else if (e.key === 'Escape') {
          e.preventDefault();
          finish(false);
        }
      });
      edit.addEventListener('blur', () => finish(true));
      textEl.replaceWith(edit);
      edit.focus();
      edit.select();
    }

    function draw() {
      const prevScroll = list.scrollTop;
      const left = items.filter((i) => !i.done).length;
      const doneCount = items.length - left;

      const right = document.createElement('div');
      right.className = 'head-right';
      const count = document.createElement('span');
      const num = document.createElement('b');
      num.textContent = String(left);
      count.append('남은 일 ', num, '개');
      right.append(count);
      if (doneCount > 0) {
        const clearBtn = document.createElement('button');
        clearBtn.type = 'button';
        clearBtn.className = 'clear-done';
        clearBtn.textContent = '완료 비우기';
        clearBtn.onclick = () => {
          for (const i of items) if (i.done) clearPending(i);
          items = items.filter((i) => !i.done);
          save();
          draw();
        };
        right.append(clearBtn);
      }
      head.replaceChildren('할 일', right);

      const rows = ctx.options.hideDone ? items.filter((i) => !i.done) : items;
      list.replaceChildren(
        ...rows.map((item) => {
          const li = document.createElement('li');
          if (item.done) li.className = 'done';
          const box = document.createElement('button');
          box.type = 'button';
          box.className = 'box';
          box.textContent = item.done ? '✓' : '';
          box.setAttribute('role', 'checkbox');
          box.setAttribute('aria-checked', String(Boolean(item.done)));
          box.setAttribute('aria-label', `${item.text} ${item.done ? '완료 해제' : '완료 표시'}`);
          const text = document.createElement('span');
          text.className = 'text';
          text.textContent = item.text;
          text.title = '더블클릭하여 수정';
          const del = document.createElement('button');
          del.type = 'button';
          del.className = 'del';
          del.textContent = '×';
          del.setAttribute('aria-label', `${item.text} 삭제`);
          const toggle = () => {
            clearPending(item);
            if (!items.includes(item)) return;
            item.done = !item.done;
            save();
            if (!editingItem) draw();
          };
          box.onclick = toggle;
          text.onclick = () => {
            clearPending(item);
            pendingClicks.set(
              item,
              setTimeout(() => {
                pendingClicks.delete(item);
                toggle();
              }, 220),
            );
          };
          text.ondblclick = () => {
            clearPending(item);
            startEdit(item, text);
          };
          del.onclick = () => {
            clearPending(item);
            items = items.filter((i) => i !== item);
            save();
            draw();
          };
          li.append(box, text, del);
          return li;
        }),
      );
      if (!rows.length) {
        const none = document.createElement('li');
        none.className = 'none';
        none.textContent = items.length ? '모두 끝냈어요.' : '할 일이 없어요.';
        list.append(none);
      }
      list.scrollTop = prevScroll;
    }

    input.addEventListener('keydown', (e) => {
      if (e.key !== 'Enter' || e.isComposing) return;
      const text = input.value.trim();
      if (!text) return;
      items = [...items, { text, done: false }];
      input.value = '';
      save();
      draw();
      list.scrollTop = list.scrollHeight;
    });

    draw();
    return () => {
      for (const t of pendingClicks.values()) clearTimeout(t);
      pendingClicks.clear();
    };
  },
};
