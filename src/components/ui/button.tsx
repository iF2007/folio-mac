import { Button as BaseButton } from '@base-ui/react/button'
import { cva, type VariantProps } from 'class-variance-authority'
import type { ComponentProps } from 'react'
import { cn } from '@/lib/utils'

const buttonVariants = cva(
  'inline-flex items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-blue disabled:pointer-events-none disabled:opacity-50 whitespace-nowrap select-none cursor-pointer',
  {
    variants: {
      variant: {
        default: 'bg-accent-blue-btn text-white hover:opacity-90',
        selected:
          'border border-selected-border bg-selected-bg text-selected-ink font-semibold shadow-xs hover:bg-selected-bg/90',
        secondary:
          'bg-surface-elevated text-ink border border-hairline hover:border-ink-muted',
        ghost: 'text-ink-secondary hover:bg-surface-elevated hover:text-ink',
        danger: 'bg-danger-btn text-white hover:opacity-90',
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
