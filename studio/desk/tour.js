// The guided tour: seven steps, and which of them a person has done. No browser objects.

/**
 * `state` is plain: `time` (simulated seconds), `operated` (a part was operated), `waveforms` and
 * `violations` (the panel is in view), `probes` and `found` (how many), `example` (id of the open
 * one), `changed` (a circuit was edited) and `exported`.
 */
export const STEPS = [
  { id: 'run', title: 'Run simulation', how: 'Press Run. The time at the bottom starts to count.', when: state => state.time > 0 },
  { id: 'operate', title: 'Operate part', how: 'While it runs, turn a potentiometer or press a button on the circuit. The menu at the top left opens examples.', when: state => state.operated },
  { id: 'waves', title: 'Open Waveforms', how: 'Press Waveforms, or choose Tools, Oscilloscope.', when: state => state.waveforms },
  { id: 'probe', title: 'Probe net', how: 'In Waveforms press Add probe, then select a wire or a pin of the circuit.', when: state => state.probes > 0 },
  { id: 'violations', title: 'Open Violations', how: 'Open the example LED overcurrent, run it, then open Violations.', when: state => state.example === 'mistake' && state.violations && state.found > 0 },
  { id: 'edit', title: 'Edit circuit', how: 'Press Edit circuit. Move a part, or add one from the Library. Then press Done.', when: state => state.changed },
  { id: 'export', title: 'Export project', how: 'Choose File, Export project. You get one file with your circuit.', when: state => state.exported },
];

/** The ids of the steps done, in their order. A step once done stays done. */
export const tick = (done, state) => STEPS.filter(step => done.includes(step.id) || step.when(state)).map(({ id }) => id);

/** The place of the first step that is not done, or null when all are. */
export function next(done) {
  const at = STEPS.findIndex(({ id }) => !done.includes(id));
  return at < 0 ? null : at;
}
