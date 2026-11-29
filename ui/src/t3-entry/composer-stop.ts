const generations = new WeakMap<object, { current: number }>();

export function composerSendGeneration(scope: object) {
  let generation = generations.get(scope);
  if (!generation) {
    generation = { current: 0 };
    generations.set(scope, generation);
  }
  return generation;
}
