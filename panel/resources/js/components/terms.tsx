import { Choice } from '@/components/ui/field';

const REPOSITORY = 'https://github.com/alecscodes/respaldo/blob/main';

const BLOCKS = [
    { colour: 'bg-mint', title: 'Free to use', text: 'Anyone can use, change and share it.' },
    { colour: 'bg-yellow', title: 'Not for sale', text: 'Nobody may sell it or charge money for it.' },
    { colour: 'bg-orange', title: 'At your own risk', text: 'No warranty. Always keep another backup.' },
];

export function Terms({ error }: { error?: string }) {
    return (
        <div className="grid gap-3">
            <ul className="grid gap-3">
                {BLOCKS.map(({ colour, title, text }) => (
                    <li key={title} className={`${colour} outline-block scheme-light px-3.5 py-3 text-ink`}>
                        <b className="heading block">{title}</b>
                        {text}
                    </li>
                ))}
            </ul>
            <p className="flex flex-wrap gap-4 font-bold">
                <a className="underline" href={`${REPOSITORY}/LICENSE`} target="_blank" rel="noreferrer">
                    Read the license
                </a>
                <a className="underline" href={`${REPOSITORY}/DISCLAIMER.md`} target="_blank" rel="noreferrer">
                    Read the disclaimer
                </a>
            </p>
            <Choice type="checkbox" name="terms" value="1" required error={error}>
                I have read the license and the disclaimer, I have checked the code, and I accept them.
            </Choice>
        </div>
    );
}

export function Footer() {
    return (
        <footer className="scheme-dark flex flex-wrap gap-x-6 gap-y-2 bg-page px-4 py-6 text-ink lg:px-8">
            <b>Respaldo</b>
            <span>Free to use, not for sale</span>
            <span>Provided as is, use at your own risk</span>
            <a className="underline" href={REPOSITORY.replace('/blob/main', '')} target="_blank" rel="noreferrer">
                Source code
            </a>
        </footer>
    );
}
