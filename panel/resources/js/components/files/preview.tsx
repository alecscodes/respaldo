import { type ReactNode, useEffect, useState } from 'react';

import { SidePanel } from '@/components/ui/side-panel';
import { choiceOf, isPicture, orderFiles, type Place } from '@/lib/files';

const TEXT_BYTES = 256 * 1024;

type Props = { app: string; backup: number; place: Place; onClose: () => void };

/** The start of a file as text. It never becomes a part of the page. */
const textAt = async (address: string) => {
    const response = await fetch(address, { headers: { Range: `bytes=0-${TEXT_BYTES - 1}` } });
    if (!response.ok) throw new Error('The vault cannot show it now. Try again later.');
    const size = Number(response.headers.get('content-range')?.split('/')[1] ?? 0);
    return { text: await response.text(), isCut: size > TEXT_BYTES };
};

/** A picture, or the start of a text. The vault sends nothing that a browser would run. */
export function Preview({ app, backup, place, onClose }: Props) {
    const [content, setContent] = useState<ReactNode>(<p role="status">Loading</p>);

    useEffect(() => {
        const cannot = <p>This file cannot be shown here. Download it.</p>;
        const show = async () => {
            const address = await orderFiles(app, backup, 'view', [choiceOf(place)]);
            if (isPicture(place.name)) {
                return (
                    <img src={address} alt={place.name} onError={() => setContent(cannot)} className="outline-block" />
                );
            }
            const { text, isCut } = await textAt(address);
            if (text.includes('\0')) return cannot;
            return (
                <>
                    {text === '' && <p>The file is empty.</p>}
                    {isCut && <p>Only the first {TEXT_BYTES / 1024} KB are shown.</p>}
                    <pre className="text-sm break-words whitespace-pre-wrap">{text}</pre>
                </>
            );
        };
        show().then(setContent, (error: Error) => setContent(<p role="alert">{error.message}</p>));
    }, [app, backup, place]);

    return (
        <SidePanel title={place.name} isWide onClose={onClose}>
            {content}
        </SidePanel>
    );
}
