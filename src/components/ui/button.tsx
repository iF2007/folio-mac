import { Button as BaseButton } from '@base-ui/react/button'
import { cva, type VariantProps } from 'class-variance-authority'
import type { ComponentProps } from 'react'
import { cn } from '@/lib/utils'

const buttonVariants = cva(
  'inline-flex items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue disabled:pointer-events-none disabled:opacity-50 whitespace-nowrap select-none cursor-pointer',
  {
    variants: {
      variant: {
        default:
          'bg-accent-blue-btn text-white shadow-xs ring-1 ring-accent-blue/60 hover:opacity-95',
        secondary:
          'bg-surface-elevated text-ink border border-hairline hover:border-ink-muted hover:bg-surface',
        ghost: 'text-ink-secondary hover:bg-surface-elevated hover:text-ink',
        selected: 'border border-accent-blue-border bg-accent-blue-soft font-semibold text-accent-blue hover:bg-accent-blue-soft hover:text-accent-blue',
        danger: 'bg-danger-btn text-white shadow-xs hover:opacity-90',
      },
      size: {
        sm: 'h-7 px-2.5 text-xs',
        md: 'h-8 px-3 text-xs',
        icon: 'h-8 w-8',
      },
    },
    defaultVariants: {
      variant: 'secondary',
      size: 'md',
    },
  },
)

export interface ButtonProps
  extends ComponentProps<typeof BaseButton>,
    VariantProps<typeof buttonVariants> {}

export function Button({ className, variant, size, ...props }: ButtonProps) {
  return (
    <BaseButton
      className={cn(buttonVariants({ variant, size }), className)}
      {...props}
    />
  )
}
