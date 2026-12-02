import { useState, type InputHTMLAttributes } from 'react'

type Props = Omit<InputHTMLAttributes<HTMLInputElement>, 'type'>

export function PasswordInput(props: Props) {
  const [visible, setVisible] = useState(false)
  return <span className="password-input"><input {...props} type={visible ? 'text' : 'password'} /><button type="button" className="password-toggle" aria-label={visible ? 'Hide password' : 'Show password'} aria-pressed={visible} onClick={() => setVisible(current => !current)}>{visible ? '◉' : '◌'}</button></span>
}
