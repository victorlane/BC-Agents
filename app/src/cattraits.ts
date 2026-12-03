
const option = <V extends string>(value: V, label: string) => ({ value, label });

export const catOptions = {
  coat: [
    option("orange", "Orange Tabby"), option("calico", "Calico"),
    option("tuxedo", "Tuxedo"), option("silver", "Silver"),
    option("cream", "Cream"), option("black", "Black"),
  ],
  ears: [
    option("pointed", "Pointed"), option("round", "Round"),
    option("folded", "Folded"),
  ],
  tail: [
    option("short", "Short"), option("medium", "Medium"),
    option("long", "Long"),
  ],
  eyes: [
    option("amber", "Amber"), option("green", "Green"),
    option("blue", "Blue"), option("copper", "Copper"),
  ],
} as const;

export type CatAppearance = {
  [K in keyof typeof catOptions]: (typeof catOptions)[K][number]["value"];
};

export const defaultAppearance: CatAppearance = { coat: "orange", ears: "pointed", tail: "long", eyes: "green" };

function sample<T>(items: readonly T[]): T {
  return items[Math.floor(Math.random() * items.length)];
}

export function randomAppearance(previous?: CatAppearance): CatAppearance {
  const coats = catOptions.coat.filter(({ value }) => value !== previous?.coat);
  return {
    coat: sample(coats).value, ears: sample(catOptions.ears).value,
    tail: sample(catOptions.tail).value, eyes: sample(catOptions.eyes).value,
  };
}
