import type { ReactNode } from 'react';

import { Icon } from '@/components/icon';
import { type Entry, isDatabase, pathOf } from '@/lib/files';
import { useList } from '@/lib/lists';

const MOST = 100;

type Props = {
    /** Where the lists of the backup are, up to the path. */
    address: string;
    /** The open folder. */
    path: string;
    /** A link to a folder. */
    linkTo: (path: string, content: ReactNode, className: string) => ReactNode;
};

const ITEM =
    'flex items-center gap-2 rounded px-2 py-1.5 hover:bg-soft aria-[current]:scheme-light aria-[current]:bg-lilac aria-[current]:text-ink';

/** What is in a folder, and in those of its folders that lead to the open one. */
function Level({ address, path, linkTo, of }: Props & { of: string }) {
    const { items } = useList<Entry>(address + encodeURIComponent(of));
    const folders = items.filter((entry) => entry.kind === 'dir');
    return (
        <ul className="grid gap-0.5">
            {folders.slice(0, MOST).map((folder) => {
                const own = pathOf(folder);
                const isOpen = path === own || path.startsWith(`${own}/`);
                const content = (
                    <>
                        <Icon name="folder" />
                        <span className="truncate">{folder.name}</span>
                    </>
                );
                return (
                    <li key={folder.name}>
                        {linkTo(own, content, ITEM)}
                        {isOpen && (
                            <div className="ml-3.5">
                                <Level address={address} path={path} linkTo={linkTo} of={own} />
                            </div>
                        )}
                    </li>
                );
            })}
            {folders.length > MOST && <li className="px-2 py-1.5 text-sm text-muted">More are in the list</li>}
            {of === '/' && items.some(isDatabase) && (
                <li className="flex items-center gap-2 px-2 py-1.5">
                    <Icon name="machine" />
                    Databases
                </li>
            )}
        </ul>
    );
}

export function Tree(props: Props) {
    return (
        <nav aria-label="Folders" className="max-h-[calc(100dvh-280px)] overflow-y-auto max-xl:hidden">
            <Level {...props} of="/" />
        </nav>
    );
}
