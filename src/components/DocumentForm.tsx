import { useState, type FormEvent } from 'react'
import { chooseDocumentFile, formatFileSize } from '../services/documentService'
import { DOCUMENT_TYPES, type DocumentFormValues, type DocumentRecord, type SelectedFile } from '../types/document'

const blank: DocumentFormValues = { title: '', document_type: 'Other', document_date: new Date().toISOString().slice(0, 10), reference_number: '', person_or_organization: '', department: '', description: '', tags: '' }
interface Props { initial?: DocumentRecord; departmentName?: string; categories?: string[]; tags?: string[]; onCancel: () => void; onSave: (values: DocumentFormValues, file?: SelectedFile) => Promise<void> }

function errorMessage(reason: unknown): string {
  console.error('Failed to save document:', reason)
  if (reason instanceof Error) return reason.message
  if (typeof reason === 'string') return reason
  if (reason && typeof reason === 'object' && 'message' in reason && typeof reason.message === 'string') return reason.message
  return 'Unable to save document.'
}

export function DocumentForm({ initial, departmentName, categories = [], tags = [], onCancel, onSave }: Props) {
  const [values, setValues] = useState<DocumentFormValues>(initial ? { title: initial.title, document_type: initial.document_type, document_date: initial.document_date, reference_number: initial.reference_number ?? '', person_or_organization: initial.person_or_organization ?? '', department: initial.department ?? '', description: initial.description ?? '', tags: initial.tags ?? '' } : { ...blank, department: departmentName ?? '' })
  const [file, setFile] = useState<SelectedFile | undefined>()
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)
  const update = (key: keyof DocumentFormValues, value: string) => setValues((current) => ({ ...current, [key]: value }))
  const selectFile = async () => { try { setError(''); const selected = await chooseDocumentFile(); if (selected) setFile(selected) } catch (reason) { setError(reason instanceof Error ? reason.message : 'Unable to select this file.') } }
  const submit = async (event: FormEvent) => { event.preventDefault(); setError(''); if (!initial && !file) { setError('Select a file before saving.'); return } if (!values.title.trim() || !values.document_date) { setError('Title and document date are required.'); return } setSaving(true); try { await onSave(values, file) } catch (reason) { const message = errorMessage(reason); setError(message.startsWith('DUPLICATE:') ? `This file already exists in the archive (${message.slice(9)}).` : import.meta.env.DEV ? `Failed to save document: ${message}` : 'Unable to save document.') } finally { setSaving(false) } }
  const categoryOptions = [...new Set([...(categories.length ? categories : DOCUMENT_TYPES), ...(initial ? [initial.document_type] : [])])]
  return <form className="document-form" onSubmit={submit}><div className="form-heading"><div><span className="eyebrow">{initial ? 'Edit metadata' : 'New archive record'}</span><h2>{initial ? 'Update document details' : 'Add a document'}</h2></div><button type="button" className="button ghost" onClick={onCancel}>Cancel(ሰርዝ)</button></div>
    <div className="form-grid"><label>Title(ርዕስ) *<input value={values.title} onChange={(event) => update('title', event.target.value)} autoFocus /></label><label>Category(መደብ) *<select value={values.document_type} onChange={(event) => update('document_type', event.target.value)}>{categoryOptions.map((item) => <option key={item}>{item}</option>)}</select></label><label>Document date(የተመዘገበት ቀን) *<input type="date" value={values.document_date} onChange={(event) => update('document_date', event.target.value)} /></label><label>Reference number(መለያ ቁጥር)<input value={values.reference_number} onChange={(event) => update('reference_number', event.target.value)} /></label><label>Person / Organization(የመዝጋቢ ስም)<input value={values.person_or_organization} onChange={(event) => update('person_or_organization', event.target.value)} /></label><label>ክፍል<input value={values.department} readOnly aria-readonly="true" /></label><label className="full">Tags(መለያ ስም-ይቦታ ላይ የፍይሉን ባለቤት እንዲሁም በኃላ ላይ ለፍልጋ ሲገብ ለፍለጋ የሚያገልግል ስም ያስገብ እንዲሁም ከ1 በላይ ለመፃፍ የ , ምልክት እያረጉ መቀጠል ይችላሉ።)<input list="archive-tags" value={values.tags} onChange={(event) => update('tags', event.target.value)} placeholder="Separate tags with commas" /><datalist id="archive-tags">{tags.map((tag) => <option key={tag} value={tag} />)}</datalist></label><label className="full">Description(መግለጫ)<textarea rows={4} value={values.description} onChange={(event) => update('description', event.target.value)} /></label></div>
    {!initial && <div className="file-picker"><div><span className="eyebrow">Document file(ፍይሉን ይምረጡ) *</span><strong>{file ? file.fileName : 'No file selected-ምን ፍይል አላስገብም'}</strong>{file && <small>{formatFileSize(file.fileSize)} · {file.mimeType.split('/').pop()?.toUpperCase()}</small>}</div><button type="button" className="button secondary" onClick={() => void selectFile()}>Select file</button></div>}
    {error && <p className="form-error" role="alert">{error}</p>}<div className="form-actions"><button type="button" className="button ghost" onClick={onCancel}>Cancel(ሰርዝ)</button><button className="button primary" disabled={saving}>{saving ? 'Saving…' : initial ? 'Save changes' : 'Save document'}</button></div>
  </form>
}
