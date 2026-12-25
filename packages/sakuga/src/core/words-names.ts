// Lightweight katakana word names and tuple types exported from the root entrypoint.
// Heavy Potrace vector path payloads live under `@impasto/sakuga/words`.

export type SakugaWordTuple = readonly [width: number, height: number, path: string];

export const SAKUGA_WORD_NAMES = ["bachi", "basa", "basha", "bashi", "bon", "buon", "byun", "dododo", "dogon", "don", "doon", "fuwa", "gachan", "gigigi", "gogo", "hyun", "hyururu", "ka", "kacha", "kachi", "kasha", "katakata", "kira", "kiraan", "kyu", "pachin", "patapata", "pon", "shakin", "shu", "shubaba", "shun", "shupa", "shururu", "supa", "zubaan", "zudon", "zuza"] as const;

export type SakugaWordName = (typeof SAKUGA_WORD_NAMES)[number];
