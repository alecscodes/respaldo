import { type ReactNode, useEffect, useRef } from 'react';

import { Icon } from '@/components/icon';

type Props = { title: string; isWide?: boolean; onClose: () => void; children: ReactNode };

/** The browser keeps the focus inside, closes it with Escape and gives the focus back. */
export function SidePanel({ title, isWide = false, onClose, children }: Props) {
    const dialog = useRef<HTMLDialogElement>(null);

    useEffect(() => dialog.current?.showModal(), []);

    return (
        <dialog
            ref={dialog}
            onClose={onClose}
            onClick={(event) => event.target === dialog.current && dialog.current.close()}
            aria-label={title}
            className={`${isWide ? 'max-w-[900px]' : 'max-w-[470px]'} fixed inset-y-0 right-0 left-auto m-0 h-dvh max-h-none w-full border-l-[2.5px] border-ink bg-page text-ink backdrop:bg-shade`}
        >
            <div className="grid content-start gap-4 p-6">
                <div className="flex items-start gap-4">
                    <h2 className="heading flex-1 text-2xl break-words">{title}</h2>
                    <button
                        type="button"
                        onClick={() => dialog.current?.close()}
                        className="-m-2 rounded p-2"
                        aria-label="Close"
                    >
                        <Icon name="close" />
                    </button>
                </div>
                {children}
            </div>
        </dialog>
    );
}
