import { type DragEvent, type ReactNode, useRef, useState } from 'react';

import { Button } from '@/components/ui/button';
import { type Picked, pickedFrom, pickedFromDrop } from '@/lib/picked';

type Props = { title: string; children: ReactNode; onPick: (picked: Picked[]) => void };

/** Takes files and folders that are dropped, or chosen in a dialog. */
export function Picker({ title, children, onPick }: Props) {
    const files = useRef<HTMLInputElement>(null);
    const folder = useRef<HTMLInputElement>(null);
    const [isOver, setIsOver] = useState(false);

    const drop = async (event: DragEvent) => {
        event.preventDefault();
        setIsOver(false);
        onPick(await pickedFromDrop(event.dataTransfer.items));
    };
    const over = (event: DragEvent) => {
        event.preventDefault();
        setIsOver(true);
    };
    const input = {
        type: 'file',
        multiple: true,
        hidden: true,
        onChange: ({ currentTarget }: { currentTarget: HTMLInputElement }) => {
            const picked = pickedFrom(currentTarget.files ?? []);
            currentTarget.value = ''; // the same files can be chosen again
            onPick(picked);
        },
    };

    return (
        <div
            onDragOver={over}
            onDragLeave={() => setIsOver(false)}
            onDrop={(event) => void drop(event)}
            className={`${isOver ? 'bg-soft' : ''} rounded-big grid justify-items-center gap-3 border-[2.5px] border-dashed border-ink px-4 py-8 text-center`}
        >
            <h2 className="heading text-xl break-words">{title}</h2>
            {children}
            <div className="flex flex-wrap justify-center gap-3">
                <Button variant="quiet" onClick={() => files.current?.click()}>
                    Choose files
                </Button>
                <Button variant="quiet" onClick={() => folder.current?.click()}>
                    Choose a folder
                </Button>
            </div>
            <input {...input} ref={files} aria-label="Files" />
            <input {...input} ref={folder} aria-label="Folder" webkitdirectory="" />
        </div>
    );
}
