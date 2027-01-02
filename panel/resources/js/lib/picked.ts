/** Files that somebody chose or dropped, with the path that they get in the upload. */
export type Picked = { path: string; file: File };

/** The most that the vault takes in one upload. */
export const MOST_FILES = 10_000;

/** With a folder, the browser says where in it each file is. */
export const pickedFrom = (files: Iterable<File>): Picked[] =>
    [...files].map((file) => ({ path: file.webkitRelativePath || file.name, file }));

const fileOf = (entry: FileSystemFileEntry) => new Promise<File>((resolve, reject) => entry.file(resolve, reject));

/** A browser gives the content of a folder in portions, until one is empty. */
const contentOf = async (folder: FileSystemDirectoryEntry): Promise<FileSystemEntry[]> => {
    const reader = folder.createReader();
    const all: FileSystemEntry[] = [];
    for (;;) {
        const some = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
        if (some.length === 0) return all;
        all.push(...some);
    }
};

const addAll = async (entries: FileSystemEntry[], picked: Picked[]) => {
    for (const entry of entries) {
        if (picked.length > MOST_FILES) return; // too many anyway
        if (entry.isDirectory) await addAll(await contentOf(entry as FileSystemDirectoryEntry), picked);
        else picked.push({ path: entry.fullPath.slice(1), file: await fileOf(entry as FileSystemFileEntry) });
    }
};

/** Everything that was dropped, with what is in its folders. */
export async function pickedFromDrop(items: DataTransferItemList): Promise<Picked[]> {
    // The browser forgets them as soon as it can do something else.
    const entries = [...items].map((item) => item.webkitGetAsEntry()).filter((entry) => entry !== null);
    const picked: Picked[] = [];
    await addAll(entries, picked);
    return picked;
}
