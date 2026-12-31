// 위젯 내용을 앱에 저장한다. 한 번에 하나씩 보내고, 밀린 것은 가장 새 내용만 보낸다.
// 보낸 순서를 번호(write)로 적어, 앱이 늦게 닿은 옛 내용으로 새 내용을 덮지 않게 한다.
// 실패한 내용은 남겨 두었다가 다음 저장이나 flush 때 다시 보낸다.
export function createSaver(send, { onSaved, onFailed }) {
  let writes = 0;
  let pending = null;
  let active = null;

  async function drain() {
    while (pending) {
      const job = pending;
      pending = null;
      try {
        await send(...job);
        onSaved();
      } catch {
        onFailed();
        if (!pending) {
          pending = job;
          break;
        }
      }
    }
    active = null;
    return !pending;
  }

  return {
    save(command, args) {
      writes += 1;
      pending = [command, { ...args, write: writes }];
      return this.flush();
    },
    // 남은 내용이 모두 저장됐으면 true, 저장하지 못했으면 false로 끝난다.
    flush() {
      if (pending && !active) active = drain();
      return active ?? Promise.resolve(true);
    },
    // 페이지가 닫힐 때는 앞선 저장이 끝나기를 기다릴 수 없어 바로 보낸다.
    sendNow() {
      if (!pending) return;
      send(...pending).catch(() => {});
      pending = null;
    },
  };
}
