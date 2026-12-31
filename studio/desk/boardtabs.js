// Which of several boards is looked at. No browser objects.

/** The board of a part or net: what stands before the first dot of its name, if a board is called so. */
export function boardOfName(boards, name) {
  const first = name.split('.')[0];
  return boards?.some(board => board.name === first) && name.includes('.') ? first : '';
}

/** `describe.boards` with one of them chosen: its drawing under `describe.pcb`, or the first one's. */
export function chooseBoard(describe, name) {
  const board = describe.boards.find(board => board.name === name) ?? describe.boards[0];
  describe.pcb = { ...board.pcb, name: board.name };
  return board.name;
}
