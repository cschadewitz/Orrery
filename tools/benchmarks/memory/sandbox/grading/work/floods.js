// Work that prints without end, as fast as it is read, and never lets its probe go on.
const more = () => process.stdout.write("x".repeat(65536), more);
more();
await new Promise(() => {});

export const sum = (a, b) => a + b;
