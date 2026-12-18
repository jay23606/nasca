import { Router } from 'express';
import type { Request, Response } from 'express';
import type { CreateProduct, Product } from '../types';

export function productRouter(): Router {
  const router = Router();

  router.get('/', (req: Request, res: Response<Product[]>) => {
    res.json([]);
  });

  router.get('/:id', (req: Request, res: Response<Product>) => {
    const id = req.params.id;
    res.json({ id } as Product);
  });

  router.post('/', (req: Request<{}, Product, CreateProduct>, res: Response<Product>) => {
    res.status(201).json({} as Product);
  });

  return router;
}
